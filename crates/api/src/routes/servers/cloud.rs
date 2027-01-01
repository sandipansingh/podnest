//! Renting servers. These cost money.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    ActorKind, Feature,
    areas::{
        connections::{open, target_of},
        servers::{
            ServerRef,
            cloud::{Order, RemoveFromCloud, RentServer, Rented, Wanted},
        },
    },
};
use podnest_core::{Error, Result};
use podnest_db::{entities::connections, sea_orm::EntityTrait};
use podnest_integrations::clouds::{Choice, CloudProvider, CloudSize};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    later::Id, routes::connections::room,
};

pub(super) fn add_to(routes: Routes) -> Routes {
    routes
        .read(routes!(options))
        .change::<RentServer>(routes!(rent))
        .change::<RemoveFromCloud>(routes!(remove))
}

/// How Podnest rented a server.
#[derive(Debug, Serialize, ToSchema)]
pub struct RentedServer {
    pub connection_id: String,
    /// The server's name in the account at the cloud.
    pub name: String,
    pub location: String,
    pub size: String,
    pub image: String,
    /// The price that was agreed to, without tax.
    pub monthly_price: Option<String>,
    /// `waiting`, `sent` (nobody knows yet whether it worked), `dropped` (nothing was ordered) or
    /// `placed`.
    pub order: &'static str,
    /// The server's ID at the cloud.
    pub cloud_id: Option<String>,
}

impl From<Rented> for RentedServer {
    fn from(rented: Rented) -> Self {
        let (order, cloud_id) = match rented.order {
            Order::Waiting => ("waiting", None),
            Order::Sent => ("sent", None),
            Order::Dropped => ("dropped", None),
            Order::Placed(id) => ("placed", Some(id)),
        };
        Self {
            connection_id: rented.connection_id,
            name: rented.name,
            location: rented.location,
            size: rented.size,
            image: rented.image,
            monthly_price: rented.monthly_price,
            order,
            cloud_id,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CloudChoices {
    pub locations: Vec<CloudChoice>,
    pub sizes: Vec<CloudServerSize>,
    pub images: Vec<CloudChoice>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CloudChoice {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CloudServerSize {
    pub id: String,
    pub name: String,
    pub cpus: u32,
    pub memory_mb: u64,
    pub disk_gb: u64,
    pub arm: bool,
    pub offers: Vec<CloudOffer>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CloudOffer {
    pub location: String,
    /// Without tax, such as `3.79 EUR`. Empty if the cloud does not tell it.
    pub monthly_price: Option<String>,
}

impl From<Choice> for CloudChoice {
    fn from(choice: Choice) -> Self {
        Self { id: choice.id, name: choice.name }
    }
}

impl From<CloudSize> for CloudServerSize {
    fn from(size: CloudSize) -> Self {
        let offer = |offer: podnest_integrations::clouds::Offer| CloudOffer {
            location: offer.location,
            monthly_price: offer.monthly_price,
        };
        Self {
            id: size.id,
            name: size.name,
            cpus: size.cpus,
            memory_mb: size.memory_mb,
            disk_gb: size.disk_gb,
            arm: size.arm,
            offers: size.offers.into_iter().map(offer).collect(),
        }
    }
}

/// What a cloud rents out, and the prices
///
/// It asks the cloud each time.
#[utoipa::path(get, path = "/connections/{id}/servers-to-rent", operation_id = "list_cloud_choices",
    params(("id" = String, Path)), responses((status = 200, body = CloudChoices)))]
async fn options(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<CloudChoices> {
    state.cx.features.check(&[Feature::RentServer])?;
    let row = connections::Entity::find_by_id(id)
        .one(state.cx.db.read())
        .await?
        .ok_or_else(|| Error::not_found("connection"))?;
    let target = target_of(&row.team_id, &row.id);
    caller.require("connections.read", &target)?;
    caller.require("servers.create", &target)?;
    let asked = async { open::<dyn CloudProvider>(&state.cx, &row).await?.options().await };
    let options = room::ask(&row.team_id, room::LONGEST, asked).await?;
    Ok(Json(CloudChoices {
        locations: options.locations.into_iter().map(Into::into).collect(),
        sizes: options.sizes.into_iter().map(Into::into).collect(),
        images: options.images.into_iter().map(Into::into).collect(),
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewCloudServer {
    /// Empty means every team can use it. Only the first team may add such a server.
    pub team_id: Option<String>,
    pub name: String,
    pub connection_id: String,
    pub location: String,
    pub size: String,
    pub image: String,
    /// Exactly as `GET /connections/{id}/servers-to-rent` shows it. If the cloud asks for another
    /// price when the server is ordered, nothing is bought.
    pub monthly_price: Option<String>,
    /// Any text of 8 to 100 characters, made up once for each order. Sending the same one again
    /// orders nothing.
    pub order_key: String,
}

/// Every purchase needs a person's own yes to exactly this server and price. An AI always waits for
/// one, because `servers.rent` can't be allowed in `mcp.allowed_actions`.
fn check_buyer(caller: &Caller) -> Result<()> {
    if caller.actor.kind == ActorKind::ApiKey {
        return Err(Error::conflict(
            "An API key can't rent a server, because that costs money. A person has to do it.",
        ));
    }
    Ok(())
}

/// Rent a new server and add it. This costs money
///
/// Read the server to see how the order goes. Podnest never sends an order twice.
#[utoipa::path(post, path = "/servers/create-in-cloud", operation_id = "rent_server",
    request_body = NewCloudServer, responses((status = 200, body = Changed<Id>)))]
async fn rent(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewCloudServer>,
) -> Result<ChangeAnswer<ServerRef>, ApiError> {
    if !plan.plan {
        check_buyer(&caller)?;
    }
    let what = Wanted {
        connection_id: new.connection_id,
        location: new.location,
        size: new.size,
        image: new.image,
        monthly_price: new.monthly_price,
        order_key: new.order_key,
    };
    let action = RentServer::new(new.team_id, new.name, what)?;
    caller.change(&state, plan, action).await
}

/// Give a rented server back, with everything on it
///
/// It stays in the list until the cloud has deleted it. If the cloud refuses, the server says why.
#[utoipa::path(post, path = "/servers/{id}/remove-from-cloud", operation_id = "give_server_back",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn remove(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<ServerRef>, ApiError> {
    caller.change(&state, plan, RemoveFromCloud { id }).await
}
