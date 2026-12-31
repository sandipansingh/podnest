//! `/scim/v2/Users`.

use axum::{
    extract::{Path as Address, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use podnest_actions::areas::scim::{CreateScimUser, DeleteScimUser, PersonEdit, UpdateScimUser};
use podnest_db::{
    entities::scim_users::{Column, Entity},
    sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect},
};
use serde_json::{Map, Value};
use utoipa_axum::routes;

use super::{
    answer::{ScimError, Wanted, body_error, list, location, scim_json},
    caller::ScimCaller,
    filter::{self, Path},
    read,
};
use crate::{
    ApiError, AppState, Body, PlanOnly, Query, Routes, routes::auth::password::clean_email,
};

pub fn routes(routes: Routes) -> Routes {
    routes
        .read(routes!(find))
        .change::<CreateScimUser>(routes!(create))
        .read(routes!(one))
        .change::<UpdateScimUser>(routes!(replace))
        .change::<UpdateScimUser>(routes!(change))
        .change::<DeleteScimUser>(routes!(delete))
}

/// People of the company, sent by SCIM
///
/// Takes `filter`, `startIndex`, `count`, `attributes` and `excludedAttributes`, as RFC 7644 says.
#[utoipa::path(get, path = "/scim/v2/Users", operation_id = "list_scim_users",
    responses((status = 200, body = Value, content_type = "application/scim+json")))]
async fn find(
    State(state): State<AppState>,
    caller: ScimCaller,
    Query(wanted): Query<Wanted>,
) -> Result<Response, ScimError> {
    let db = state.cx.db.read();
    let mut rows = Entity::find().filter(Column::TeamId.eq(caller.team_id.as_str()));
    for (path, value) in filter::parse_optional(wanted.filter.as_deref())? {
        rows = match (path.name.as_str(), path.part.as_deref()) {
            ("id", None) => rows.filter(Column::Id.eq(value)),
            ("externalid", None) => rows.filter(Column::ExternalId.eq(value)),
            ("username", None) => rows.filter(Column::UserName.eq(value.to_lowercase())),
            ("emails", None | Some("value")) => rows.filter(Column::Email.eq(value.to_lowercase())),
            _ => return Err(filter::unknown(&path)),
        };
    }
    let total = rows.clone().count(db).await?;
    let (start, count) = wanted.page();
    let rows = match count {
        0 => Vec::new(),
        _ => rows.order_by_asc(Column::Id).offset(start - 1).limit(count).all(db).await?,
    };
    Ok(list(read::people(&state, &caller.team_id, rows, &wanted).await?, total, start))
}

/// One person, sent by SCIM
#[utoipa::path(get, path = "/scim/v2/Users/{id}", operation_id = "read_scim_user",
    params(("id" = String, Path)),
    responses((status = 200, body = Value, content_type = "application/scim+json")))]
async fn one(
    State(state): State<AppState>,
    caller: ScimCaller,
    Address(id): Address<String>,
    Query(wanted): Query<Wanted>,
) -> Result<Response, ScimError> {
    let person = read::one_person(&state, &caller.team_id, &id, &wanted).await?;
    Ok(scim_json(StatusCode::OK, &person))
}

/// Add a person by SCIM
#[utoipa::path(post, path = "/scim/v2/Users", operation_id = "create_scim_user",
    request_body(content = Value, content_type = "application/scim+json"),
    responses((status = 201, body = Value, content_type = "application/scim+json")))]
async fn create(
    State(state): State<AppState>,
    caller: ScimCaller,
    Query(plan): Query<PlanOnly>,
    body: Result<Body<Value>, ApiError>,
) -> Result<Response, ScimError> {
    let mut person = whole(body)?;
    if person.email.is_none() {
        // Many companies use the email as the user name and send nothing else.
        let user_name = person.user_name.as_deref().unwrap_or_default();
        person.email = clean_email(user_name).ok();
    }
    let action = CreateScimUser::new(&caller.team_id, person);
    let id = action.id.clone();
    if let Some(answer) = caller.change(&state, plan, action).await? {
        return Ok(answer);
    }
    let person = read::one_person(&state, &caller.team_id, &id, &Wanted::default()).await?;
    let mut answer = scim_json(StatusCode::CREATED, &person);
    if let Ok(place) = HeaderValue::from_str(&location(&state, &format!("/Users/{id}"))) {
        answer.headers_mut().insert(header::LOCATION, place);
    }
    Ok(answer)
}

/// Replace a person by SCIM
///
/// What is left out stays as it is. RFC 7644 leaves that choice to the server.
#[utoipa::path(put, path = "/scim/v2/Users/{id}", operation_id = "replace_scim_user",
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

/// Change a person by SCIM
#[utoipa::path(patch, path = "/scim/v2/Users/{id}", operation_id = "change_scim_user",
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
    let mut person = PersonEdit::default();
    for operation in filter::operations(body.map_err(body_error)?.0)? {
        let filter::Operation { kind, path, value } = operation;
        match path {
            Some(path) if kind == filter::Kind::Remove => set(&mut person, &path, None)?,
            Some(path) => set(&mut person, &path, Some(&value))?,
            None => set_all(&mut person, filter::object(&value)?)?,
        }
    }
    update(&state, &caller, id, plan, person).await
}

async fn update(
    state: &AppState,
    caller: &ScimCaller,
    id: String,
    plan: PlanOnly,
    person: PersonEdit,
) -> Result<Response, ScimError> {
    let action = UpdateScimUser { id: id.clone(), team_id: caller.team_id.clone(), person };
    if let Some(answer) = caller.change(state, plan, action).await? {
        return Ok(answer);
    }
    let person = read::one_person(state, &caller.team_id, &id, &Wanted::default()).await?;
    Ok(scim_json(StatusCode::OK, &person))
}

/// Remove a person by SCIM. They lose access to the team at once
#[utoipa::path(delete, path = "/scim/v2/Users/{id}", operation_id = "delete_scim_user",
    params(("id" = String, Path)), responses((status = 204)))]
async fn delete(
    State(state): State<AppState>,
    caller: ScimCaller,
    Address(id): Address<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<Response, ScimError> {
    let action = DeleteScimUser { id, team_id: caller.team_id.clone() };
    let answer = caller.change(&state, plan, action).await?;
    Ok(answer.unwrap_or_else(|| StatusCode::NO_CONTENT.into_response()))
}

fn whole(body: Result<Body<Value>, ApiError>) -> Result<PersonEdit, ScimError> {
    let body = body.map_err(body_error)?.0;
    let mut person = PersonEdit::default();
    set_all(&mut person, filter::object(&body)?)?;
    Ok(person)
}

fn set_all(person: &mut PersonEdit, values: &Map<String, Value>) -> Result<(), ScimError> {
    values.iter().try_for_each(|(name, value)| set(person, &Path::parse(name), Some(value)))
}

/// Attributes that Podnest has no use for are ignored, such as a department or a password.
/// `None` takes the value away.
fn set(person: &mut PersonEdit, path: &Path, value: Option<&Value>) -> Result<(), ScimError> {
    // `null` means the same as a value that is not there.
    let value = value.filter(|value| !value.is_null());
    let required = |name: &str| {
        ScimError::new("invalidValue", format!("{name} needs a value and cannot be removed."))
    };
    match (path.name.as_str(), path.part.as_deref()) {
        ("username", None) => {
            let value = value.ok_or_else(|| required("userName"))?;
            person.user_name = Some(filter::text("userName", value)?);
        }
        ("active", None) => {
            person.active = Some(match value.ok_or_else(|| required("active"))? {
                Value::Bool(active) => *active,
                // Entra ID sends it as a text.
                Value::String(text) if text.eq_ignore_ascii_case("true") => true,
                Value::String(text) if text.eq_ignore_ascii_case("false") => false,
                _ => return Err(ScimError::new("invalidValue", "active is true or false.")),
            });
        }
        ("externalid", None) => person.external_id = Some(optional("externalId", value)?),
        ("displayname", None) => person.display_name = Some(optional("displayName", value)?),
        ("name", None) => match value {
            Some(value) => {
                for (part, value) in filter::object(value)? {
                    let part = Some(part.to_lowercase());
                    let path = Path { name: "name".to_owned(), filter: None, part };
                    set(person, &path, Some(value))?;
                }
            }
            None => {
                person.given_name = Some(String::new());
                person.family_name = Some(String::new());
            }
        },
        ("name", Some("givenname")) => person.given_name = Some(optional("givenName", value)?),
        ("name", Some("familyname")) => person.family_name = Some(optional("familyName", value)?),
        ("emails", None | Some("value")) => {
            // Other emails, such as the private one, are not kept.
            let other = |filter: &String| {
                let filter = filter.to_lowercase();
                filter.contains("type") && !filter.contains("\"work\"")
            };
            if !path.filter.as_ref().is_some_and(other) {
                let value = value.ok_or_else(|| required("The email"))?;
                if let Some(email) = work_email(value)? {
                    person.email = Some(clean_email(&email)?);
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn optional(name: &str, value: Option<&Value>) -> Result<String, ScimError> {
    value.map_or(Ok(String::new()), |value| filter::text(name, value))
}

/// The main email, or else the one for work, or else the only one.
fn work_email(value: &Value) -> Result<Option<String>, ScimError> {
    let emails = match value {
        Value::Array(emails) => emails.as_slice(),
        one => std::slice::from_ref(one),
    };
    let is_main = |email: &&Value| email["primary"] == true;
    let is_work = |email: &&Value| {
        email["type"].as_str().is_some_and(|kind| kind.eq_ignore_ascii_case("work"))
    };
    let only = || emails.first().filter(|_| emails.len() == 1);
    let email = emails.iter().find(is_main).or_else(|| emails.iter().find(is_work)).or_else(only);
    let text = |email: &Value| match email {
        Value::Object(email) => filter::text("emails", email.get("value").unwrap_or(&Value::Null)),
        email => filter::text("emails", email),
    };
    email.map(text).transpose()
}
