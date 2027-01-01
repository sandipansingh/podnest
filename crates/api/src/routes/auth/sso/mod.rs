//! Company login with OIDC and SAML.
//!
//! This file has the settings of a connection. `sign_in.rs` lets people in, `waiting.rs` remembers
//! who is at a provider's page right now, and `saml.rs` talks to the helper in `helpers/saml`.

mod saml;
mod sign_in;
mod waiting;

use std::collections::BTreeMap;

use axum::{
    Json,
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
};
use podnest_actions::{
    Ref,
    areas::sso::{
        ChangeConnection, CreateConnection, DeleteConnection, JOIN_ROLE, ON_SIGN_IN_PAGE, OURS,
        Settings, describe, open, pack, shown, target,
    },
    instance_team,
};
use podnest_core::{Config, Error, Result, Secret, new_id};
use podnest_db::{
    entities::sso_connections,
    kinds::SsoKind,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use podnest_integrations::sign_in::SignInProvider;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, BASE, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query,
    Routes,
    later::Id,
    list::{Order, PageQuery},
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(list))
        .read(routes!(read))
        .change::<CreateConnection>(routes!(create))
        .change::<ChangeConnection>(routes!(change))
        .change::<DeleteConnection>(routes!(delete))
        .read(routes!(metadata))
        .read(routes!(find))
        .read(routes!(buttons))
        .read(routes!(sign_in::start))
        .read(routes!(sign_in::link))
        .read(routes!(sign_in::callback))
        .read(routes!(sign_in::callback_with_form))
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct SsoConnection {
    pub id: String,
    pub team_id: String,
    pub kind: SsoKind,
    pub name: String,
    /// The part after the @ of the emails that may be matched to a person of the team
    pub domains: Vec<String>,
    pub enabled: bool,
    /// Whether people can sign in with it. A SAML connection first needs the provider's metadata
    pub ready: bool,
    /// The role of people who sign in here for the first time. Empty: they need an invite
    pub join_role_id: Option<String>,
    /// Whether everybody sees a button for it on the sign-in page. Empty: this team cannot have
    /// one, because it is not the first team of the install
    pub on_sign_in_page: Option<bool>,
    /// Without the secret ones
    pub settings: BTreeMap<String, String>,
    /// Register exactly this address at the provider
    pub callback_url: Option<String>,
    /// For SAML, our metadata and also our entity ID. Give it to the provider
    pub metadata_url: Option<String>,
}

#[derive(Clone, Debug, Deserialize, ToSchema)]
pub struct NewSsoConnection {
    pub team_id: String,
    pub kind: SsoKind,
    pub name: String,
    pub domains: Vec<String>,
    /// For `oidc`: `issuer`, `client_id` and `client_secret`. For `saml`: `metadata`, or
    /// `idp_issuer`, `idp_sign_in_url` and `idp_certificates`, which can also be added later.
    /// Secrets in it are never returned
    pub settings: Value,
}

#[derive(Clone, Debug, Deserialize, ToSchema)]
pub struct EditSsoConnection {
    pub name: Option<String>,
    pub domains: Option<Vec<String>>,
    pub enabled: Option<bool>,
    /// People with a checked email of one of the domains then join with this role, without an
    /// invite. It cannot be one with every right. An empty text switches it off again
    pub join_role_id: Option<String>,
    /// Show a button for it to everybody on the sign-in page. Only for the first team
    pub on_sign_in_page: Option<bool>,
    /// Only what is different. An empty value keeps the old one
    pub settings: Option<Value>,
}

/// A company login to sign in with
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct SsoChoice {
    /// Go on at `/sso/{id}/start`
    pub id: String,
    pub name: String,
    pub kind: SsoKind,
}

/// Where Podnest and its callbacks are, as the browser and the provider see them.
fn address(config: &Config, id: &str, page: &str) -> Option<String> {
    let domain = config.dashboard_domain.as_ref()?;
    Some(format!("https://{domain}{BASE}/sso/{id}/{page}"))
}

fn view(state: &AppState, row: sso_connections::Model, first_team: &str) -> Result<SsoConnection> {
    let mut settings = open(&state.cx.secrets, &row)?;
    let join_role_id = settings.remove(JOIN_ROLE).map(|role| role.expose().to_owned());
    let on_page = settings.remove(ON_SIGN_IN_PAGE).is_some();
    let saml = row.kind == SsoKind::Saml;
    Ok(SsoConnection {
        ready: !saml || saml::is_ready(&settings),
        join_role_id,
        on_sign_in_page: (row.team_id == first_team).then_some(on_page),
        settings: shown(&settings),
        callback_url: address(&state.config, &row.id, "callback"),
        metadata_url: address(&state.config, &row.id, "metadata").filter(|_| saml),
        domains: domains(&row),
        id: row.id,
        team_id: row.team_id,
        kind: row.kind,
        name: row.name,
        enabled: row.enabled,
    })
}

fn domains(row: &sso_connections::Model) -> Vec<String> {
    serde_json::from_value(row.domains.0.clone()).unwrap_or_default()
}

/// The part of an email after the last @, in small letters.
fn domain_of(email: &str) -> Option<String> {
    email.trim().rsplit_once('@').map(|(_, domain)| domain.to_ascii_lowercase())
}

/// Company logins you can see
#[utoipa::path(get, path = "/sso-connections", operation_id = "list_sso_connections",
    params(PageQuery), responses((status = 200, body = Page<SsoConnection>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
) -> Answer<Page<SsoConnection>> {
    let rows = sso_connections::Entity::find()
        .filter(sso_connections::Column::TeamId.is_in(caller.access.team_ids()));
    let show = |row: sso_connections::Model| {
        caller.access.allows("sso.read", &target(&row)).then_some(row)
    };
    let (db, id) = (state.cx.db.read(), sso_connections::Column::Id);
    let id_of = |row: &sso_connections::Model| row.id.clone();
    let page = page.read(db, rows, id, Order::OldestFirst, id_of, show).await?;
    let first_team = instance_team(db).await?;
    let items = page.items.into_iter().map(|row| view(&state, row, &first_team));
    let items: Result<_> = items.collect();
    Ok(Json(Page { items: items?, next: page.next }))
}

async fn find_row(state: &AppState, id: &str) -> Result<sso_connections::Model> {
    let row = sso_connections::Entity::find_by_id(id).one(state.cx.db.read()).await?;
    row.ok_or_else(|| Error::not_found("company login"))
}

/// One company login
#[utoipa::path(get, path = "/sso-connections/{id}", operation_id = "read_sso_connection",
    params(("id" = String, Path)), responses((status = 200, body = SsoConnection)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<SsoConnection> {
    let row = find_row(&state, &id).await?;
    caller.require("sso.read", &target(&row))?;
    let first_team = instance_team(state.cx.db.read()).await?;
    Ok(Json(view(&state, row, &first_team)?))
}

/// Add a company login
#[utoipa::path(post, path = "/sso-connections", operation_id = "create_sso_connection",
    request_body = NewSsoConnection, responses((status = 200, body = Changed<Id>)))]
async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewSsoConnection>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let mut action = CreateConnection {
        id: new_id("sso"),
        team_id: new.team_id,
        kind: new.kind,
        name: new.name,
        domains: new.domains,
        enabled: true,
        settings: pack(&Settings::new()),
    };
    // Before the helper or the slow making of a key is asked for anything.
    let team = podnest_actions::Target {
        team_id: action.team_id.clone(),
        project_id: None,
        environment_id: None,
        kind: "team",
        id: Some(action.team_id.clone()),
    };
    caller.require("sso.create", &team)?;
    let old = match new.kind {
        SsoKind::Oidc => Settings::new(),
        SsoKind::Saml => saml::new_key().await?,
    };
    action.settings = pack(&merge(&state, new.kind, old, new.settings).await?);
    caller.change(&state, plan, action).await
}

/// Change a company login
#[utoipa::path(patch, path = "/sso-connections/{id}", operation_id = "change_sso_connection",
    params(("id" = String, Path)), request_body = EditSsoConnection,
    responses((status = 200, body = Changed<Id>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditSsoConnection>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let row = find_row(&state, &id).await?;
    caller.require("sso.update", &target(&row))?;
    let made_from = Some(describe(&row));
    let mut settings = open(&state.cx.secrets, &row)?;
    if let Some(new) = edit.settings {
        let ours = OURS.map(|name| settings.remove_entry(name));
        settings = merge(&state, row.kind, settings, new).await?;
        settings.extend(ours.into_iter().flatten());
    }
    match edit.join_role_id {
        Some(none) if none.is_empty() => drop(settings.remove(JOIN_ROLE)),
        Some(role) => drop(settings.insert(JOIN_ROLE.to_owned(), role.into())),
        None => {}
    }
    match edit.on_sign_in_page {
        Some(true) => drop(settings.insert(ON_SIGN_IN_PAGE.to_owned(), "yes".into())),
        Some(false) => drop(settings.remove(ON_SIGN_IN_PAGE)),
        None => {}
    }
    let action = ChangeConnection {
        domains: edit.domains.unwrap_or_else(|| domains(&row)),
        id,
        name: edit.name.unwrap_or(row.name),
        enabled: edit.enabled.unwrap_or(row.enabled),
        settings: pack(&settings),
        made_from,
    };
    caller.change(&state, plan, action).await
}

/// Remove a company login
#[utoipa::path(delete, path = "/sso-connections/{id}", operation_id = "delete_sso_connection",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DeleteConnection { id }).await
}

/// Podnest's side of a SAML connection, for the provider
#[utoipa::path(get, path = "/sso/{connection}/metadata", operation_id = "read_sso_metadata",
    params(("connection" = String, Path)),
    responses((status = 200, body = String, content_type = "application/samlmetadata+xml")))]
async fn metadata(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let row = find_row(&state, &id).await?;
    if row.kind != SsoKind::Saml {
        return Err(Error::not_found("company login").into());
    }
    let xml = saml::metadata(&saml::service(&state.config, &row, &open(&state.cx.secrets, &row)?)?);
    Ok(([(header::CONTENT_TYPE, "application/samlmetadata+xml")], xml).into_response())
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct FindQuery {
    email: String,
}

/// The company logins for an email. It says nothing about whether the person exists
#[utoipa::path(get, path = "/sso/find", operation_id = "find_sso_connections", params(FindQuery),
    responses((status = 200, body = Vec<SsoChoice>)))]
async fn find(
    State(state): State<AppState>,
    Query(query): Query<FindQuery>,
) -> Answer<Vec<SsoChoice>> {
    let Some(domain) = domain_of(&query.email) else { return Ok(Json(Vec::new())) };
    let rows = sso_connections::Entity::find().filter(sso_connections::Column::Enabled.eq(true));
    let rows = rows.all(state.cx.db.read()).await?;
    let fitting = rows.into_iter().filter(|row| domains(row).contains(&domain));
    Ok(Json(fitting.map(|row| SsoChoice { id: row.id, name: row.name, kind: row.kind }).collect()))
}

/// The company logins that the first team shows to everybody on the sign-in page
#[utoipa::path(get, path = "/sso/buttons", operation_id = "list_sso_buttons",
    responses((status = 200, body = Vec<SsoChoice>)))]
async fn buttons(State(state): State<AppState>) -> Answer<Vec<SsoChoice>> {
    let db = state.cx.db.read();
    let on = sso_connections::Column::Enabled.eq(true);
    let rows = sso_connections::Entity::find()
        .filter(on)
        .order_by_asc(sso_connections::Column::Id)
        .all(db)
        .await?;
    let mut shown = Vec::new();
    if rows.is_empty() {
        return Ok(Json(shown));
    }
    let first_team = instance_team(db).await?;
    for row in rows.into_iter().filter(|row| row.team_id == first_team) {
        let one = view(&state, row, &first_team)?;
        if one.ready && one.on_sign_in_page == Some(true) {
            shown.push(SsoChoice { id: one.id, name: one.name, kind: one.kind });
        }
    }
    Ok(Json(shown))
}

/// Puts what a person filled in over the old settings, and checks the result.
async fn merge(state: &AppState, kind: SsoKind, old: Settings, new: Value) -> Result<Settings> {
    let known: &[&str] = match kind {
        SsoKind::Oidc => &["issuer", "client_id", "client_secret"],
        SsoKind::Saml => &["metadata", "idp_issuer", "idp_sign_in_url", "idp_certificates"],
    };
    let Value::Object(new) = new else {
        return Err(Error::invalid("settings", "The settings must be names with values."));
    };
    let mut filled_in = Settings::new();
    for (name, value) in new {
        if !known.contains(&name.as_str()) {
            return Err(Error::invalid(&name, format!("There is no setting {name}.")));
        }
        let Value::String(value) = value else {
            return Err(Error::invalid(&name, format!("The setting {name} must be a text.")));
        };
        if !value.trim().is_empty() {
            filled_in.insert(name, Secret::from(value.trim()));
        }
    }
    match kind {
        SsoKind::Oidc => {
            let changed = |name| filled_in.get(name).is_some_and(|new| old.get(name) != Some(new));
            if !old.is_empty() && changed("issuer") && !filled_in.contains_key("client_secret") {
                // Otherwise the saved secret could be sent anywhere, and read there.
                let message = "Enter the client secret again, because the issuer is a new one.";
                return Err(Error::invalid("client_secret", message));
            }
            let mut settings = old;
            settings.extend(filled_in);
            oidc(&settings, false)?;
            Ok(settings)
        }
        SsoKind::Saml => saml::merge(state, old, filled_in).await,
    }
}

/// Opening it checks the settings, but does not connect. Only the first team's provider may be in a
/// private network.
fn oidc(settings: &Settings, first_team: bool) -> Result<Box<dyn SignInProvider>> {
    let mut settings = settings.clone();
    settings.retain(|name, _| !OURS.contains(&name.as_str()));
    let settings = settings.into();
    podnest_integrations::open_with::<dyn SignInProvider>("oidc", settings, first_team)
}
