//! Servers from a cloud.
//!
//! An order costs a person's money. So Podnest writes down that it sends one before it does, and
//! never sends it again, whatever happened in between. If nobody knows how it ended, the person
//! has to look.

use std::time::Duration;

use anyhow::Context;
use podnest_actions::{
    Actor, Feature,
    areas::{
        connections::{find_in_team, open},
        servers::{
            Credentials,
            cloud::{ForgetGivenBack, Order, Rented, SaveOrder, Step},
        },
    },
    instance_team, preview, run,
};
use podnest_core::{Error, Result};
use podnest_db::entities::servers;
use podnest_integrations::clouds::{CloudProvider, CloudState, NewServer};
use tokio::time::{Instant, sleep};

use super::{Servers, address, link::first_contact_via};

/// How often to ask whether a new server is ready.
const ASK_EVERY: Duration = Duration::from_secs(5);
/// Most clouds need less than two minutes. After this, a person can order another check.
const LONGEST_START: Duration = Duration::from_secs(15 * 60);
/// About 20 seconds in all.
const SAVE_TRIES: u32 = 5;
const SAVE_AGAIN: Duration = Duration::from_secs(5);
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
        let (engine, forget) = (Actor::system("engine"), || ForgetGivenBack { id: row.id.clone() });
        preview(&self.cx, &engine, forget()).await?;
        let cloud = self.cloud(&row, &rented).await?;
        // The connection may lead to another account by now, where nobody knows this server.
        // Deleting it there would seem to work.
        cloud.state(&id).await.map_err(|error| unknown(&rented, error))?;
        cloud.remove(&id).await?;
        run(&self.cx, &engine, forget()).await?;
        Ok(())
    }

    /// A new server shows its key only once its SSH has started.
    pub(super) async fn contact(&self, row: &servers::Model, rented: bool) -> Result<String> {
        let (host, port) = address(row)?;
        let via = self.via(row).await?;
        let started = Instant::now();
        loop {
            match first_contact_via(via.clone(), host, port).await {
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
        let offer = if rented.is_too_old(self.cx.clock.now_ms()) {
            Err(Error::conflict("The order waited too long. Rent the server again."))
        } else if let Err(planned) = self.cx.features.check(&[Feature::RentServer]) {
            // It was agreed to before an update, which has left this out.
            Err(planned)
        } else {
            self.offer(row, rented).await
        };
        let cloud = match offer {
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
        self.save_id(row, &server.id).await?;
        Ok(server.id)
    }

    /// Tries more than once, because without the ID Podnest could never give the server back.
    async fn save_id(&self, row: &servers::Model, id: &str) -> Result<()> {
        for _ in 1..SAVE_TRIES {
            match self.save_order(&row.id, Step::Place(id.to_owned())).await {
                Ok(()) => return Ok(()),
                Err(error) => tracing::error!("the ID {id} of {} is not saved: {error}", row.name),
            }
            sleep(SAVE_AGAIN).await;
        }
        self.save_order(&row.id, Step::Place(id.to_owned())).await.map_err(|error| {
            tracing::error!("the ID {id} of {} is not saved: {error}", row.name);
            Error::conflict(format!(
                "The server was bought and has the ID {id} at the cloud, but Podnest could not \
                 save that. Look in your account for it."
            ))
        })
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
                Err(error @ Error::NotFound { .. }) => return Err(unknown(rented, error)),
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

/// A better error for a server that the cloud does not know.
fn unknown(rented: &Rented, error: Error) -> Error {
    if !matches!(error, Error::NotFound { .. }) {
        return error;
    }
    Error::conflict(format!(
        "The cloud knows no server {} in the account of this connection. Maybe it was deleted \
         there, or the connection was changed to another account. Look in your account: while the \
         server is there, you pay for it. If it is gone, remove it here.",
        rented.name
    ))
}
