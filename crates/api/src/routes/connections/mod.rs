//! Connections to Git hosts, DNS providers, clouds and others, and what each provider needs.

pub(crate) mod room;

use std::collections::BTreeMap;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    areas::{
        connections::{
            ChangeConnection, ConnectionRef, CreateConnection, DeleteConnection, Fields, open,
            provider, read_settings, target_of,
        },
        git::health,
    },
    instance_team,
};
use podnest_core::{Error, Result, Secret, SecretBox};
use podnest_db::{
    entities::connections,
    kinds::ConnectionKind,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use podnest_integrations::{
    Label, ProviderInfo,
    ai::AiProvider,
    all,
    clouds::CloudProvider,
    dns::DnsProvider,
    git::GitHost,
    network::Reach,
    registries::{self, ImageRegistry},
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
    Routes::new()
        .read(routes!(list))
        .read(routes!(read))
        .change::<CreateConnection>(routes!(create))
        .change::<ChangeConnection>(routes!(change))
        .change::<DeleteConnection>(routes!(delete))
        .read(routes!(list_providers))
        .read(routes!(test))
        .read(routes!(list_image_tags))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Connection {
    pub id: String,
    pub team_id: String,
    pub kind: ConnectionKind,
    /// The `id` of its provider in `GET /providers`.
    pub provider: String,
    pub name: String,
    /// `ok` if it worked the last time, `failing` if its token or key was refused, and
    /// `unchecked` until it was used.
    pub status: String,
    /// When a Git host last sent a message that was signed right, such as for a push. Empty if
    /// none has arrived yet.
    pub last_message_at: Option<i64>,
    /// The fields that are filled in.
    pub settings: Vec<ConnectionField>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ConnectionField {
    /// The `id` of the field in `GET /providers`.
    pub name: String,
    pub secret: bool,
    /// Empty for a secret one, which is never shown again.
    pub value: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewConnection {
    pub team_id: String,
    pub kind: ConnectionKind,
    pub provider: String,
    pub name: String,
    /// The fields that `GET /providers` names.
    pub settings: BTreeMap<String, Value>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditConnection {
    pub name: Option<String>,
    /// Only the fields that change. The others keep their values, and `null` empties one. If a
    /// field that is not secret changes, the secret ones must be filled in again.
    pub settings: Option<BTreeMap<String, Value>>,
}

fn show(
    secrets: &SecretBox,
    row: connections::Model,
    last_message_at: Option<i64>,
) -> Result<Connection> {
    let provider = provider(row.kind, &row.provider);
    // A field nobody knows any more may have been a secret.
    let is_secret = |name: &str| {
        let field = provider.and_then(|p| p.fields.iter().find(|field| field.id == name));
        field.is_none_or(|field| field.secret)
    };
    let settings = read_settings(secrets, &row)?.into_iter().map(|(name, value)| {
        let secret = is_secret(&name);
        let value = (!secret).then(|| value.expose().to_owned());
        ConnectionField { name, secret, value }
    });
    Ok(Connection {
        settings: settings.collect(),
        id: row.id,
        team_id: row.team_id,
        kind: row.kind,
        provider: row.provider,
        name: row.name,
        status: row.status,
        last_message_at,
    })
}

/// Forms send text, but a script may send a number or a switch.
fn fields(settings: BTreeMap<String, Value>) -> Result<Fields> {
    let field = |(name, value): (String, Value)| {
        let value = match value {
            Value::Null => None,
            Value::String(text) => Some(Secret::from(text)),
            Value::Bool(_) | Value::Number(_) => Some(Secret::from(value.to_string())),
            _ => {
                let message = format!("The field {name} has a wrong value. It must be a text.");
                return Err(Error::invalid(name, message));
            }
        };
        Ok((name, value))
    };
    settings.into_iter().map(field).collect()
}

/// Connections of your teams
#[utoipa::path(get, path = "/connections", operation_id = "list_connections", params(PageQuery),
    responses((status = 200, body = Page<Connection>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
) -> Answer<Page<Connection>> {
    let rows = connections::Entity::find()
        .filter(connections::Column::TeamId.is_in(caller.access.team_ids()));
    let visible = |row: connections::Model| {
        caller.access.allows("connections.read", &target_of(&row.team_id, &row.id)).then_some(row)
    };
    let (db, id) = (state.cx.db.read(), connections::Column::Id);
    let page = page.read(db, rows, id, Order::OldestFirst, |row| row.id.clone(), visible).await?;
    let messages = health::last_messages(db, page.items.iter().map(|row| &*row.id)).await?;
    let items = page.items.into_iter().map(|row| {
        let last_message_at = messages.get(&row.id).copied();
        show(&state.cx.secrets, row, last_message_at)
    });
    Ok(Json(Page { items: items.collect::<Result<_>>()?, next: page.next }))
}

/// One connection
#[utoipa::path(get, path = "/connections/{id}", operation_id = "read_saved_connection",
    params(("id" = String, Path)), responses((status = 200, body = Connection)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Connection> {
    let row = find(&state, &caller, &id).await?;
    let last = health::last_messages(state.cx.db.read(), [&*row.id]).await?.remove(&row.id);
    Ok(Json(show(&state.cx.secrets, row, last)?))
}

/// Connect a provider. This only saves the settings
#[utoipa::path(post, path = "/connections", operation_id = "create_connection",
    request_body = NewConnection, responses((status = 200, body = Changed<Id>)))]
async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewConnection>,
) -> Result<ChangeAnswer<ConnectionRef>, ApiError> {
    let settings = fields(new.settings)?;
    let action = CreateConnection::new(new.team_id, new.kind, new.provider, new.name, settings);
    caller.change(&state, plan, action).await
}

/// Change a connection
#[utoipa::path(patch, path = "/connections/{id}", operation_id = "change_connection",
    params(("id" = String, Path)), request_body = EditConnection,
    responses((status = 200, body = Changed<Id>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditConnection>,
) -> Result<ChangeAnswer<ConnectionRef>, ApiError> {
    let settings = fields(edit.settings.unwrap_or_default())?;
    caller.change(&state, plan, ChangeConnection { id, name: edit.name, settings }).await
}

/// Forget a connection. At the provider nothing changes
#[utoipa::path(delete, path = "/connections/{id}", operation_id = "delete_connection",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<ConnectionRef>, ApiError> {
    caller.change(&state, plan, DeleteConnection { id }).await
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Tested {
    pub ok: bool,
    /// Why it does not work
    pub problem: Option<String>,
}

/// Opens a connection for a question that changes nothing at the provider.
async fn find(state: &AppState, caller: &Caller, id: &str) -> Result<connections::Model> {
    let row = connections::Entity::find_by_id(id).one(state.cx.db.read()).await?;
    let row = row.ok_or_else(|| Error::not_found("connection"))?;
    caller.require("connections.read", &target_of(&row.team_id, &row.id))?;
    Ok(row)
}

async fn reach(state: &AppState, row: &connections::Model) -> Result<Reach> {
    Ok(Reach::new(instance_team(state.cx.db.read()).await? == row.team_id))
}

/// Try a connection now
///
/// It asks the provider something harmless, such as for the list of repositories. Secret stores and
/// log services cannot be tried this way.
#[utoipa::path(get, path = "/connections/{id}/test", operation_id = "test_connection",
    params(("id" = String, Path)), responses((status = 200, body = Tested)))]
async fn test(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Tested> {
    let row = find(&state, &caller, &id).await?;
    let cx = &state.cx;
    let asked = async {
        match row.kind {
            ConnectionKind::Git => open::<dyn GitHost>(cx, &row).await?.repos().await.map(drop),
            ConnectionKind::Dns => open::<dyn DnsProvider>(cx, &row).await?.zones().await.map(drop),
            ConnectionKind::Ai => open::<dyn AiProvider>(cx, &row).await?.models().await.map(drop),
            ConnectionKind::Cloud => {
                open::<dyn CloudProvider>(cx, &row).await?.options().await.map(drop)
            }
            ConnectionKind::Registry => {
                let registry = open::<dyn ImageRegistry>(cx, &row).await?;
                registries::check_login(&*registry, reach(&state, &row).await?).await
            }
            ConnectionKind::Secrets | ConnectionKind::Logs => {
                Err(Error::conflict("Podnest cannot try this kind of connection by itself."))
            }
        }
    };
    let asked = match room::ask(&row.team_id, room::LONGEST_LIST, asked).await {
        // It says nothing about the connection.
        Err(Error::TooMany) => return Err(Error::TooMany.into()),
        asked => asked,
    };
    health::answered(cx, &row, &asked).await?;
    let problem = match asked {
        Ok(()) => None,
        Err(error @ Error::Internal(_)) => return Err(error.into()),
        Err(error) => Some(error.public_message()),
    };
    Ok(Json(Tested { ok: problem.is_none(), problem }))
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct OfImage {
    /// With or without a version, such as `ghcr.io/acme/shop`.
    image: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ImageTags {
    /// `latest` first, then by the numbers in the names, at most 5,000
    pub tags: Vec<String>,
}

/// Versions of an image, asked from the registry of a connection
#[utoipa::path(get, path = "/connections/{id}/image-tags", operation_id = "list_image_tags",
    params(("id" = String, Path), OfImage), responses((status = 200, body = ImageTags)))]
async fn list_image_tags(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(of): Query<OfImage>,
) -> Answer<ImageTags> {
    let row = find(&state, &caller, &id).await?;
    let registry = open::<dyn ImageRegistry>(&state.cx, &row).await?;
    let reach = reach(&state, &row).await?;
    let tags = registries::tags(&*registry, of.image.trim(), reach);
    Ok(Json(ImageTags { tags: room::ask(&row.team_id, room::LONGEST, tags).await? }))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Provider {
    /// The name of its folder, such as `dns` or `notifications`. For a connection, `secret_stores`
    /// is the kind `secrets`, `log_sinks` is `logs`, `clouds` is `cloud` and `registries` is
    /// `registry`.
    pub kind: String,
    pub id: String,
    pub name: String,
    /// Not tried with a real account yet.
    pub experimental: bool,
    pub fields: Vec<ProviderField>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ProviderField {
    pub id: String,
    pub name: String,
    pub help: String,
    pub secret: bool,
    pub required: bool,
}

impl From<ProviderInfo> for Provider {
    fn from(info: ProviderInfo) -> Self {
        let field = |field: &podnest_integrations::Field| ProviderField {
            id: field.id.to_owned(),
            name: field.name.to_owned(),
            help: field.help.to_owned(),
            secret: field.secret,
            required: field.required,
        };
        Self {
            kind: serde_json::to_value(info.kind)
                .ok()
                .and_then(|kind| kind.as_str().map(str::to_owned))
                .unwrap_or_default(),
            id: info.id.to_owned(),
            name: info.name.to_owned(),
            experimental: info.label == Label::Experimental,
            fields: info.fields.iter().map(field).collect(),
        }
    }
}

/// Every integration and the fields it needs
///
/// It always gives all of them at once.
#[utoipa::path(get, path = "/providers", operation_id = "list_providers",
    responses((status = 200, body = Page<Provider>)))]
async fn list_providers(_: Caller) -> Answer<Page<Provider>> {
    Ok(Json(Page { items: all().into_iter().map(Into::into).collect(), next: None }))
}
