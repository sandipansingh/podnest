//! Domains for programs that Podnest does not run. Only for an Owner of the install.

use std::net::Ipv4Addr;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::{
        outside_sites::{
            self, ChangeOutsideSite, CreateOutsideSite, DeleteOutsideSite, Scheme, refused,
        },
        system,
    },
};
use podnest_core::{Error, Result};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    later::Id,
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(list))
        .change::<CreateOutsideSite>(routes!(create))
        .change::<ChangeOutsideSite>(routes!(change))
        .change::<DeleteOutsideSite>(routes!(delete))
}

/// A domain that leads to a program which Podnest does not run
#[derive(Debug, Serialize, ToSchema)]
pub struct OutsideSite {
    pub id: String,
    pub name: String,
    /// The domain that visitors open
    pub host: String,
    pub scheme: Scheme,
    /// Where the program listens, such as `192.168.1.20`
    #[schema(value_type = String)]
    pub address: Ipv4Addr,
    pub port: u16,
    /// Only signed-in people of the first team get in
    pub login_gate: bool,
    /// Whether the domain led to this server once. Before that, visitors get nothing
    pub active: bool,
    /// What is wrong, for people
    pub problem: Option<String>,
    /// Empty until the first look
    pub checked_at: Option<i64>,
}

/// Domains for programs that Podnest does not run
#[utoipa::path(get, path = "/outside-sites", operation_id = "list_outside_sites",
    responses((status = 200, body = Page<OutsideSite>)))]
async fn list(State(state): State<AppState>, caller: Caller) -> Answer<Page<OutsideSite>> {
    // The addresses say what is in the server's network, so only an Owner sees them here. The
    // history shows them too, to those of the first team who may read it: who changed what has to
    // stay clear.
    let db = state.cx.db.read();
    // They tell what is in the network of the server.
    caller.require("*", &system::target(db).await?)?;
    let mut items = Vec::new();
    for (id, site) in outside_sites::all(db).await? {
        let state = outside_sites::state(db, &id).await?;
        items.push(OutsideSite {
            id,
            name: site.name,
            host: site.host,
            scheme: site.scheme,
            address: site.address,
            port: site.port,
            login_gate: site.gate,
            active: state.active,
            problem: state.problem,
            checked_at: Some(state.checked_at).filter(|at| *at > 0),
        });
    }
    Ok(Json(Page { items, next: None }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewOutsideSite {
    /// For people, such as "Home Assistant"
    pub name: String,
    /// Such as `home.example.com`
    pub host: String,
    pub scheme: Scheme,
    /// An IPv4 address of another machine. A name is not possible, because it can lead somewhere
    /// else later
    pub address: String,
    pub port: u16,
    /// Only signed-in people of the first team get in. On if it is missing
    #[serde(default = "yes")]
    pub login_gate: bool,
}

fn yes() -> bool {
    true
}

/// Lead a domain to a program that Podnest does not run
///
/// Visitors get in as soon as the domain leads to this server.
#[utoipa::path(post, path = "/outside-sites", operation_id = "create_outside_site",
    request_body = NewOutsideSite, responses((status = 200, body = Changed<Id>)))]
async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewOutsideSite>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let host = new.host.trim().trim_end_matches('.').to_ascii_lowercase();
    let apps = state.config.apps_domain.as_deref().unwrap_or_default();
    if !apps.is_empty() && (host == apps || host.ends_with(&format!(".{apps}"))) {
        let message = format!("Names below {apps} are for the apps of Podnest. Choose another.");
        return Err(Error::invalid("host", message).into());
    }
    let site = outside_sites::OutsideSite {
        name: new.name,
        host: new.host,
        scheme: new.scheme,
        address: address(&new.address, new.port)?,
        port: new.port,
        gate: new.login_gate,
    };
    caller.change(&state, plan, CreateOutsideSite::new(site)).await
}

fn address(text: &str, port: u16) -> Result<Ipv4Addr> {
    let address = text.trim().parse().map_err(|_| {
        let message = "Write an IPv4 address such as 192.168.1.20. A name is not possible, because \
                       it can lead somewhere else later.";
        Error::invalid("address", message)
    })?;
    refused(address, port).map_or(Ok(address), |why| Err(Error::invalid("address", why)))
}

/// What is missing stays as it is
#[derive(Debug, Deserialize, ToSchema)]
pub struct EditOutsideSite {
    pub name: Option<String>,
    pub scheme: Option<Scheme>,
    pub address: Option<String>,
    pub port: Option<u16>,
    pub login_gate: Option<bool>,
}

/// Change where a domain leads, or who gets in
///
/// The domain itself stays. For another one, make a new entry.
#[utoipa::path(patch, path = "/outside-sites/{id}", operation_id = "change_outside_site",
    params(("id" = String, Path)), request_body = EditOutsideSite,
    responses((status = 200, body = Changed<Id>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditOutsideSite>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    // The port is checked with the whole entry.
    let address = edit.address.map(|text| address(&text, edit.port.unwrap_or(80))).transpose()?;
    let change = ChangeOutsideSite {
        id,
        name: edit.name,
        scheme: edit.scheme,
        address,
        port: edit.port,
        gate: edit.login_gate,
    };
    caller.change(&state, plan, change).await
}

/// Remove a domain of a program that Podnest does not run
///
/// The program itself stays as it is.
#[utoipa::path(delete, path = "/outside-sites/{id}", operation_id = "delete_outside_site",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DeleteOutsideSite { id }).await
}
