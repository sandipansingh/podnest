//! Servers that Podnest orders from a cloud. Orders cost a person's money, so each one is sent at
//! most once: what is not certain is left to the person.
//!
//! Known limit: if a copy of the database from before an order is put back within
//! `ORDER_LASTS_MS`, Podnest does not know that the order was sent, and sends it again.

use async_trait::async_trait;
use podnest_core::{Error, Result, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{servers, settings},
    kinds::{ConnectionKind, ServerKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel,
        PaginatorTrait, QueryFilter,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    Credentials, DeleteServer, ROLES, ServerRef, WAITING, check_host, enqueue_check, find,
    find_remote, target, target_of,
};
use crate::{
    Action, Change, Cx, Feature, Risk, Target, Undo,
    areas::connections::{self, find_in_team},
    instance_team, register_action,
};

/// The `handler` in the job that gives a server back to its cloud.
pub const REMOVE: &str = "servers.remove_from_cloud";

/// An order that was not sent by then is dropped. The person no longer waits for it, or the
/// database is an old copy.
pub const ORDER_LASTS_MS: i64 = 15 * 60 * 1000;

/// What was ordered, and how far the order is. Kept with the server's keys.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rented {
    pub connection_id: String,
    /// Its name at the provider.
    pub name: String,
    pub location: String,
    pub size: String,
    pub image: String,
    /// The price that a person agreed to, as in `Offer::monthly_price`. Empty if the provider did
    /// not tell it.
    pub monthly_price: Option<String>,
    /// When a person agreed to it.
    pub agreed_at_ms: i64,
    pub order: Order,
}

impl Rented {
    pub fn is_too_old(&self, now_ms: i64) -> bool {
        now_ms - self.agreed_at_ms > ORDER_LASTS_MS
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Order {
    /// Not sent yet.
    Waiting,
    /// It was sent, but no answer was saved. Nobody knows whether a server was bought.
    Sent,
    /// It was certainly not sent, and never will be.
    Dropped,
    /// The provider's own ID for the server.
    Placed(String),
}

/// What a person chose to order.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Wanted {
    pub connection_id: String,
    pub location: String,
    pub size: String,
    pub image: String,
    /// What the person saw. If the provider asks for another price, nothing is ordered.
    pub monthly_price: Option<String>,
    /// Made up once for each order. The same key never orders a second server.
    pub order_key: String,
}

/// Orders a server from a cloud and adds it. `engine` does the ordering, in the check job.
#[derive(Serialize, Deserialize)]
pub struct RentServer {
    id: String,
    /// Empty means that every team can use it. The connection then belongs to the first team.
    pub team_id: Option<String>,
    pub name: String,
    pub what: Wanted,
    credentials: Credentials,
}

impl RentServer {
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Checks nothing yet.
    pub fn new(team_id: Option<String>, name: impl Into<String>, what: Wanted) -> Result<Self> {
        let (id, credentials) = (new_id("srv"), Credentials::generate()?);
        Ok(Self { id, team_id, name: name.into(), what, credentials })
    }

    /// The team whose connection pays for it.
    async fn payer(&self, tx: &WriteTx) -> Result<String> {
        match &self.team_id {
            Some(team_id) => Ok(team_id.clone()),
            None => instance_team(&**tx).await,
        }
    }

    /// Only `a-z`, `0-9` and `-`. With the end of the ID, so that the person finds this one server
    /// in their account.
    fn cloud_name(&self) -> String {
        let end = &self.id[self.id.len().saturating_sub(6)..];
        format!("{}-{end}", podnest_core::slug(&self.name, |_| false))
    }
}

register_action!(RentServer);

#[async_trait]
impl Action for RentServer {
    const NAME: &'static str = "servers.rent";
    const PERMISSION: &'static str = "servers.create";
    /// It spends money.
    const RISK: Risk = Risk::Risky;
    type Output = ServerRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, self.team_id.clone(), &self.id).await
    }

    /// It spends the money of this connection.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let connection = connections::target_of(&self.payer(tx).await?, &self.what.connection_id);
        Ok(vec![("connections.read".to_owned(), connection)])
    }

    async fn needs_feature(&self, _tx: &WriteTx) -> Result<Vec<Feature>> {
        Ok(vec![Feature::RentServer])
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let team_id = self.payer(tx).await?;
        let connection = find_in_team(&**tx, &team_id, &self.what.connection_id).await?;
        if connection.kind != ConnectionKind::Cloud {
            return Err(Error::invalid("connection_id", "This connection is not to a cloud."));
        }
        if !(8..=100).contains(&self.what.order_key.trim().len()) {
            let message = "Make up a new text of 8 to 100 characters for each order.";
            return Err(Error::invalid("order_key", message));
        }
        // Somebody may have pressed the button twice.
        let ordering = servers::Entity::find()
            .filter(servers::Column::Name.eq(clean_name(&self.name)?))
            .filter(servers::Column::Kind.eq(ServerKind::Ssh))
            .filter(servers::Column::Host.is_null())
            .filter(match &self.team_id {
                Some(team_id) => servers::Column::TeamId.eq(team_id),
                None => servers::Column::TeamId.is_null(),
            });
        if ordering.count(&**tx).await? > 0 {
            return Err(Error::conflict(
                "A server with this name was ordered already and has no address yet. Wait for \
                 it, remove it, or use another name.",
            ));
        }
        let price = match &self.what.monthly_price {
            Some(price) => format!("{price} a month, without tax"),
            None => "a price that Podnest does not know".to_owned(),
        };
        Ok(Change {
            after: json!({
                "name": clean_name(&self.name)?,
                "connection": connection.name,
                "provider": connection.provider,
                "location": self.what.location,
                "size": self.what.size,
                "image": self.what.image,
                "monthly_price": self.what.monthly_price,
                "for_every_team": self.team_id.is_none(),
            }),
            warnings: vec![format!(
                "This costs money. {} charges your account {price}, until you give the server back.",
                connection.name
            )],
            ..Default::default()
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(ServerRef, Undo)> {
        // For example, because the answer got lost and the browser asked again. The key stays, also
        // when the server is long gone.
        let key = format!("server_order:{}:{}", self.payer(tx).await?, self.what.order_key.trim());
        let used = settings::Entity::find().filter(settings::Column::Key.eq(&key));
        if used.count(&**tx).await? > 0 {
            return Err(Error::conflict(
                "This order was sent already. Look in the list of servers, or start a new order.",
            ));
        }
        let now = cx.clock.now_ms();
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(key),
            value: Set(Some(Json(json!(now)))),
            value_sealed: Set(None),
        })
        .exec_without_returning(&**tx)
        .await?;
        let rented = Rented {
            connection_id: self.what.connection_id.clone(),
            name: self.cloud_name(),
            location: self.what.location.clone(),
            size: self.what.size.clone(),
            image: self.what.image.clone(),
            monthly_price: self.what.monthly_price.clone(),
            agreed_at_ms: now,
            order: Order::Waiting,
        };
        let credentials = Credentials { rented: Some(rented), ..self.credentials.clone() };
        servers::Entity::insert(servers::ActiveModel {
            id: Set(self.id.clone()),
            team_id: Set(self.team_id.clone()),
            name: Set(clean_name(&self.name)?),
            kind: Set(ServerKind::Ssh),
            port: Set(Some(22)),
            username: Set(Some("root".to_owned())),
            key_sealed: Set(Some(credentials.seal(&cx.secrets, &self.id)?)),
            roles: Set(Json(json!(ROLES))),
            builds_at_once: Set(1),
            status: Set(WAITING.to_owned()),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        enqueue_check(cx, tx, &self.id, super::CheckServer::NAME).await?;
        let reason = "The server was ordered. Give it back to stop paying for it.".to_owned();
        Ok((ServerRef { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// How `engine` writes down how far an order is.
#[derive(Serialize, Deserialize)]
pub struct SaveOrder {
    pub id: String,
    pub step: Step,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// Right before the order is sent. This works only once for a server, so nothing can send it
    /// again, not even a second `engine` at the same moment.
    Send,
    /// It will not be sent.
    Drop,
    /// The provider's ID for the server.
    Place(String),
    /// Its address.
    Address(String),
}

register_action!(SaveOrder);

#[async_trait]
impl Action for SaveOrder {
    const NAME: &'static str = "servers.save_order";
    const PERMISSION: &'static str = "servers.update";
    const RISK: Risk = Risk::Risky;
    type Output = ServerRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target_of(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        find_remote(tx, &self.id).await?;
        Ok(Change { after: json!({ "order": self.step }), ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(ServerRef, Undo)> {
        let server = find_remote(tx, &self.id).await?;
        let mut credentials = Credentials::open(&cx.secrets, &server)?;
        let Some(rented) = &mut credentials.rented else {
            return Err(Error::conflict("This server was not ordered by Podnest."));
        };
        // A person may have typed the address of another machine meanwhile.
        if self.step == Step::Send && server.host.is_some() {
            return Err(Error::conflict("This server has an address already."));
        }
        if self.step == Step::Send && rented.is_too_old(cx.clock.now_ms()) {
            return Err(Error::conflict("This order is too old."));
        }
        let mut row = server.into_active_model();
        match (&self.step, &rented.order) {
            (Step::Send, Order::Waiting) => rented.order = Order::Sent,
            (Step::Drop, Order::Waiting) => rented.order = Order::Dropped,
            (Step::Place(id), Order::Sent) => rented.order = Order::Placed(id.clone()),
            (Step::Address(host), Order::Placed(_)) => row.host = Set(Some(check_host(host)?)),
            _ => return Err(Error::conflict("This order is already further.")),
        }
        row.key_sealed = Set(Some(credentials.seal(&cx.secrets, &self.id)?));
        row.update(&**tx).await?;
        let reason = "This is only a note about what happened.".to_owned();
        Ok((ServerRef { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// Gives a rented server back, with everything on it. It disappears from Podnest once its cloud
/// has confirmed that.
#[derive(Serialize, Deserialize)]
pub struct RemoveFromCloud {
    pub id: String,
}

register_action!(RemoveFromCloud);

#[async_trait]
impl Action for RemoveFromCloud {
    const NAME: &'static str = REMOVE;
    const PERMISSION: &'static str = "servers.delete";
    const RISK: Risk = Risk::Risky;
    type Output = ServerRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target_of(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let change = DeleteServer { id: self.id.clone() }.preview(tx).await?;
        let warnings = vec![
            "The server and everything on its disk are deleted forever. Some clouds, such as \
             Hostinger, only stop the renewal, and it runs until the paid time is over."
                .to_owned(),
        ];
        Ok(Change { warnings, ..change })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(ServerRef, Undo)> {
        let server = find(tx, &self.id).await?;
        let rented = Credentials::open(&cx.secrets, &server)?.rented;
        if !rented.is_some_and(|rented| matches!(rented.order, Order::Placed(_))) {
            return Err(Error::conflict(
                "Podnest did not order this server, or does not know whether the order worked. \
                 Delete it in your account at the cloud, then remove it here.",
            ));
        }
        enqueue_check(cx, tx, &self.id, REMOVE).await?;
        let reason = "The cloud deletes the server with everything on it.".to_owned();
        Ok((ServerRef { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// How `engine` forgets a server that its cloud has deleted. Unlike with `DeleteServer`, there is no
/// way back: the address may belong to a stranger by now.
#[derive(Serialize, Deserialize)]
pub struct ForgetGivenBack {
    pub id: String,
}

register_action!(ForgetGivenBack);

#[async_trait]
impl Action for ForgetGivenBack {
    const NAME: &'static str = "servers.forget_given_back";
    const PERMISSION: &'static str = "servers.delete";
    const RISK: Risk = Risk::Risky;
    type Output = ServerRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target_of(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        DeleteServer { id: self.id.clone() }.preview(tx).await
    }

    async fn apply(&self, _: &Cx, tx: &WriteTx) -> Result<(ServerRef, Undo)> {
        servers::Entity::delete_by_id(&self.id).exec(&**tx).await?;
        let reason = "The cloud has deleted the server.".to_owned();
        Ok((ServerRef { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// The name of a server that was rented through this connection.
pub async fn rented_through(cx: &Cx, tx: &WriteTx, connection_id: &str) -> Result<Option<String>> {
    let all = all_rented(cx, tx).await?.into_iter();
    let mut paid = all.filter(|(_, it)| it.order != Order::Dropped);
    Ok(paid.find(|(_, it)| it.connection_id == connection_id).map(|(name, _)| name))
}

/// Each rented server with its name.
async fn all_rented(cx: &Cx, tx: &WriteTx) -> Result<Vec<(String, Rented)>> {
    let rows = servers::Entity::find().filter(servers::Column::Kind.eq(ServerKind::Ssh));
    let mut all = Vec::new();
    for row in rows.all(&**tx).await? {
        if let Some(rented) = Credentials::open(&cx.secrets, &row)?.rented {
            all.push((row.name, rented));
        }
    }
    Ok(all)
}
