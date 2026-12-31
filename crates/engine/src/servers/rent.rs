//! Servers from a cloud.
//!
//! An order costs a person's money. So Podnest writes down that it sends one before it does, and
//! never sends it again, whatever happened in between. If nobody knows how it ended, the person
//! has to look.

use std::time::Duration;

use anyhow::Context;
use podnest_actions::{
    Actor,
    areas::{
        connections::{find_in_team, open},
        servers::{
            Credentials, DeleteServer,
            cloud::{Order, Rented, SaveOrder, Step},
        },
    },
    instance_team, preview, run,
};
use podnest_core::{Error, Result};
use podnest_db::entities::servers;
use podnest_integrations::clouds::{CloudProvider, CloudState, NewServer};
use tokio::time::{Instant, sleep};

use super::{Servers, address, first_contact};

/// How often to ask whether a new server is ready.
const ASK_EVERY: Duration = Duration::from_secs(5);
/// Most clouds need less than two minutes. After this, a person can order another check.
const LONGEST_START: Duration = Duration::from_secs(15 * 60);
/// From the first start to the first answer over SSH.
const LONGEST_SSH_START: Duration = Duration::from_secs(5 * 60);

impl Servers {
    /// Orders the server if that was not done yet, and waits for its address. Does nothing if it
    /// has one.
    pub async fn rent(&self, server_id: &str) -> Result<()> {
        let row = self.row(server_id).await?;
        if row.host.is_some() {
            return Ok(());
        }
        let credentials = Credentials::open(&self.cx.secrets, &row)?;
        let rented = credentials.rented.context("a server without an address")?;
        let id = match &rented.order {
            Order::Placed(id) => id.clone(),
            Order::Waiting => self.order(&row, &rented, &credentials.public_key).await?,
            Order::Sent => {
                let reason = "Podnest was stopped before the answer came.";
                return Err(self.unclear(&row, &rented, reason).await);
            }
            Order::Dropped => {
                return Err(Error::conflict(
                    "Nothing was ordered. Remove this server and rent a new one.",
                ));
            }
        };
        let host = self.wait_for_address(&row, &rented, &id).await?;
        self.save_order(server_id, Step::Address(host)).await
    }

    /// Gives a rented server back, and forgets it once its cloud has deleted it. This is what the
    /// job of `servers.remove_from_cloud` does.
    pub async fn remove_from_cloud(&self, server_id: &str) -> Result<()> {
        let row = self.row(server_id).await?;
        let rented = Credentials::open(&self.cx.secrets, &row)?.rented;
        let Some((rented, Order::Placed(id))) = rented.map(|it| (it.clone(), it.order)) else {
            return Err(Error::conflict("Podnest does not know this server's ID in its cloud."));
        };
        // Someone may have put a service there since.
        let (engine, delete) = (Actor::system("engine"), || DeleteServer { id: row.id.clone() });
        preview(&self.cx, &engine, delete()).await?;
        self.cloud(&row, &rented).await?.remove(&id).await?;
        run(&self.cx, &engine, delete()).await?;
        Ok(())
    }

    /// A new server shows its key only once its SSH has started.
    pub(super) async fn contact(&self, row: &servers::Model, rented: bool) -> Result<String> {
        let (host, port) = address(row)?;
        let started = Instant::now();
        loop {
            match first_contact(host, port).await {
                Err(_) if rented && started.elapsed() < LONGEST_SSH_START => {
                    sleep(ASK_EVERY).await;
                }
                result => return result,
            }
        }
    }

    /// The ID of the server at the cloud.
    async fn order(
        &self,
        row: &servers::Model,
        rented: &Rented,
        public_key: &str,
    ) -> Result<String> {
        let cloud = match self.offer(row, rented).await {
            Ok(cloud) => cloud,
            Err(error) => {
                self.save_order(&row.id, Step::Drop).await?;
                let message = format!("Nothing was ordered. {}", error.public_message());
                return Err(Error::conflict(message));
            }
        };
        let new = NewServer {
            name: rented.name.clone(),
            location: rented.location.clone(),
            size: rented.size.clone(),
            image: rented.image.clone(),
            ssh_public_key: public_key.to_owned(),
            start_script: None,
        };
        // Only one can do this, and only once.
        self.save_order(&row.id, Step::Send).await?;
        let server = match cloud.create(&new).await {
            Ok(server) => server,
            Err(error) => return Err(self.unclear(row, rented, &error.public_message()).await),
        };
        tracing::info!("the server {} was ordered and has the ID {}", row.name, server.id);
        self.save_order(&row.id, Step::Place(server.id.clone())).await?;
        Ok(server.id)
    }

    /// Opens the cloud and makes sure that it still asks for the price that a person agreed to.
    async fn offer(&self, row: &servers::Model, rented: &Rented) -> Result<Box<dyn CloudProvider>> {
        let cloud = self.cloud(row, rented).await?;
        let options = cloud.options().await?;
        if !options.images.iter().any(|image| image.id == rented.image) {
            return Err(Error::conflict(format!("The image {} is gone.", rented.image)));
        }
        let size = options.sizes.iter().find(|size| size.id == rented.size);
        let mut offers = size.into_iter().flat_map(|size| &size.offers);
        let offer = offers.find(|offer| offer.location == rented.location);
        let offer = offer.ok_or_else(|| {
            let (size, location) = (&rented.size, &rented.location);
            Error::conflict(format!("The size {size} is not offered in {location} right now."))
        })?;
        if offer.monthly_price != rented.monthly_price {
            let show = |price: &Option<String>| price.clone().unwrap_or("an unknown price".into());
            return Err(Error::conflict(format!(
                "The price is now {} instead of {}. Rent the server again if that is fine.",
                show(&offer.monthly_price),
                show(&rented.monthly_price)
            )));
        }
        Ok(cloud)
    }

    async fn cloud(&self, row: &servers::Model, rented: &Rented) -> Result<Box<dyn CloudProvider>> {
        let connection = self.connection(row, rented).await?;
        open::<dyn CloudProvider>(&self.cx, &connection).await
    }

    async fn connection(
        &self,
        row: &servers::Model,
        rented: &Rented,
    ) -> Result<podnest_db::entities::connections::Model> {
        let db = self.cx.db.read();
        let team_id = match &row.team_id {
            Some(team_id) => team_id.clone(),
            None => instance_team(db).await?,
        };
        find_in_team(db, &team_id, &rented.connection_id).await
    }

    /// The error for an order that may or may not have worked.
    async fn unclear(&self, row: &servers::Model, rented: &Rented, reason: &str) -> Error {
        let account = match self.connection(row, rented).await {
            Ok(connection) => connection.name,
            Err(_) => "the cloud".to_owned(),
        };
        Error::conflict(format!(
            "The order was sent, but Podnest does not know whether it worked, so it will not \
             order it again. {reason} Look in your account at {account} for a server named {}. If \
             it is there, enter its address here and check it again. If not, remove this server \
             and rent a new one.",
            rented.name
        ))
    }

    async fn wait_for_address(
        &self,
        row: &servers::Model,
        rented: &Rented,
        id: &str,
    ) -> Result<String> {
        let cloud = self.cloud(row, rented).await?;
        let started = Instant::now();
        loop {
            match cloud.state(id).await {
                Ok(server) if server.state == CloudState::Running => {
                    if let Some(address) = server.ipv4.or(server.ipv6) {
                        return Ok(address);
                    }
                }
                Ok(_) => {}
                Err(Error::NotFound { .. }) => {
                    return Err(Error::conflict(format!(
                        "The server {} is gone from your account at the cloud. Remove it here.",
                        rented.name
                    )));
                }
                // The cloud may only be busy.
                Err(error) if started.elapsed() > LONGEST_START => return Err(error),
                Err(error) => tracing::warn!("the state of {}: {error}", row.name),
            }
            if started.elapsed() > LONGEST_START {
                return Err(Error::conflict(
                    "The server was ordered, but it is still not running. Check it again later.",
                ));
            }
            sleep(ASK_EVERY).await;
        }
    }

    async fn save_order(&self, server_id: &str, step: Step) -> Result<()> {
        let save = SaveOrder { id: server_id.to_owned(), step };
        run(&self.cx, &Actor::system("engine"), save).await?;
        Ok(())
    }
}
