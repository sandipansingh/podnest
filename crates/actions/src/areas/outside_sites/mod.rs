//! Domains for programs that Podnest does not run, such as one on another machine of a home network.
//!
//! Podnest's web server answers at the name, with HTTPS, and passes visitors on to an address and a
//! port. That opens a door into the server's own network, so only an Owner of the install may make
//! one. It never leads to the server itself, to Podnest's networks or to where a cloud hands out its
//! keys. What can be told from the address alone is refused here. `engine` knows the server's own
//! addresses and the networks of Docker, and looks again each time before it tells the web server.
//!
//! The target is an IP address and never a name, because a name can lead somewhere else tomorrow.

#[cfg(test)]
mod tests;

use std::net::Ipv4Addr;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{domains, settings},
    queue::{JobKind, NewJob, enqueue},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use podnest_integrations::network::{Place, place};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::{
    domains::{ACTIVE, read_host, star_covers},
    services::Found,
    system::{self, dashboard_names},
};
use crate::{Action, Change, Cx, LOCAL_SERVER, Ref, Risk, Target, Undo, register_action};

/// The name of the job's handler in `engine`.
pub const APPLY: &str = "outside_sites.apply";

/// How the ID of one starts. The login gate tells them from services by it.
const ID: &str = "out";
/// Each has a row in `settings` with this and its ID.
const KEY: &str = "outside_site:";
/// What `engine` found out about it.
const STATE: &str = "outside_site_state:";

pub const MOST_SITES: usize = 100;

/// Of Podnest itself: the tunnel's networks, and those of the environments.
const OWN_RANGES: [[u8; 2]; 2] = [[10, 210], [10, 211]];
/// Where Docker takes orders, if somebody opened it to the network. Whoever reaches it owns that
/// machine.
const DOCKER_PORTS: std::ops::RangeInclusive<u16> = 2375..=2377;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Scheme {
    Http,
    /// Podnest does not check the certificate of the program, because no certificate authority gives
    /// one for an address in a private network.
    Https,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutsideSite {
    /// For people.
    pub name: String,
    /// The domain that visitors open.
    pub host: String,
    pub scheme: Scheme,
    /// Where the program listens.
    pub address: Ipv4Addr,
    pub port: u16,
    /// Only signed-in people of the first team get in.
    pub gate: bool,
}

/// What `engine` found out the last time.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// The name led to this server once, so visitors get in. Before that, the web server would ask
    /// for certificates in vain.
    pub active: bool,
    /// For people.
    pub problem: Option<String>,
    pub checked_at: i64,
}

/// Whether the login gate asks about one of these, and not about a service.
pub fn is_one(id: &str) -> bool {
    id.strip_prefix(ID).is_some_and(|rest| rest.starts_with('_'))
}

/// Why no site may lead to this address, for people. Whoever tells the web server about one asks
/// this again, whatever the database says.
pub fn refused(address: Ipv4Addr, port: u16) -> Option<&'static str> {
    let [a, b, ..] = address.octets();
    if place(address.into()) == Place::Never {
        return Some(
            "This address leads to the server itself, or to where a cloud hands out its keys. Enter \
             the address of another machine.",
        );
    }
    if OWN_RANGES.contains(&[a, b]) {
        return Some(
            "This address is in a network of Podnest. For an app that runs in Podnest, add a domain \
             to the app.",
        );
    }
    if port == 0 {
        return Some("A port is a number from 1 to 65535.");
    }
    if DOCKER_PORTS.contains(&port) {
        return Some("Docker takes its orders at this port, so it must never be on the internet.");
    }
    None
}

pub async fn read(db: &impl ConnectionTrait, id: &str) -> Result<Option<OutsideSite>> {
    get(db, KEY, id).await
}

/// The oldest first.
pub async fn all(db: &impl ConnectionTrait) -> Result<Vec<(String, OutsideSite)>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let mut sites = Vec::new();
    for row in rows.all(db).await? {
        let Some(id) = row.key.strip_prefix(KEY) else { continue };
        // One damaged row must not hold up the routes of all apps.
        match serde_json::from_value(row.value.map_or(Value::Null, |value| value.0)) {
            Ok(site) => sites.push((id.to_owned(), site)),
            Err(error) => tracing::error!("{} cannot be read, so it is closed: {error}", row.key),
        }
    }
    sites.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(sites)
}

pub async fn state(db: &impl ConnectionTrait, id: &str) -> Result<State> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(format!("{STATE}{id}")));
    let Some(value) = row.one(db).await?.and_then(|row| row.value) else {
        return Ok(State::default());
    };
    // One damaged row must not hold up the routes of all apps. `engine` writes it again.
    Ok(serde_json::from_value(value.0).unwrap_or_else(|error| {
        tracing::error!("the state of {id} cannot be read, so it is closed: {error}");
        State::default()
    }))
}

/// Only for `engine`. One that is gone by now gets none.
pub async fn save_state(tx: &WriteTx, id: &str, state: &State) -> Result<()> {
    if read(&**tx, id).await?.is_some() {
        put(tx, STATE, id, Some(state)).await?;
    }
    Ok(())
}

/// Whether one of these has the name.
pub async fn has(db: &impl ConnectionTrait, host: &str) -> Result<bool> {
    Ok(all(db).await?.iter().any(|(_, site)| site.host == host))
}

/// Whether `star`, such as `*.shop.com`, would cover the name of one.
pub async fn below(db: &impl ConnectionTrait, star: &str) -> Result<bool> {
    Ok(all(db).await?.iter().any(|(_, site)| star_covers(star, &site.host)))
}

async fn get<T: for<'de> Deserialize<'de>>(
    db: &impl ConnectionTrait,
    kind: &str,
    id: &str,
) -> Result<Option<T>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(format!("{kind}{id}")));
    let value = row.one(db).await?.and_then(|row| row.value);
    value.map(|value| serde_json::from_value(value.0).internal()).transpose()
}

async fn put<T: Serialize>(tx: &WriteTx, kind: &str, id: &str, new: Option<&T>) -> Result<()> {
    let key = format!("{kind}{id}");
    settings::Entity::delete_many().filter(settings::Column::Key.eq(&*key)).exec(&**tx).await?;
    if let Some(new) = new {
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(key),
            value: Set(Some(Json(serde_json::to_value(new).internal()?))),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
    }
    Ok(())
}

async fn find(tx: &WriteTx, id: &str) -> Result<OutsideSite> {
    read(&**tx, id).await?.ok_or_else(|| Error::not_found("outside site"))
}

/// Of the install as a whole, so no other team can see or change it.
async fn target(tx: &WriteTx, id: &str) -> Result<Target> {
    Ok(Target { kind: "outside site", id: Some(id.to_owned()), ..system::target(&**tx).await? })
}

/// It opens the network that the server is in. So a role with only `system.update` is not enough.
async fn owner_only(tx: &WriteTx, id: &str) -> Result<Vec<(String, Target)>> {
    Ok(vec![("*".to_owned(), target(tx, id).await?)])
}

async fn tell_engine(cx: &Cx, tx: &WriteTx, id: &str) -> Result<()> {
    let job = NewJob {
        kind: JobKind::Update,
        payload: json!({ "handler": APPLY, "site_id": id }),
        server_id: LOCAL_SERVER.to_owned(),
        group_key: None,
        run_at_ms: cx.clock.now_ms(),
    };
    enqueue(tx, job).await.map(drop)
}

impl OutsideSite {
    /// Reads it as people type it.
    fn checked(mut self) -> Result<Self> {
        self.name = clean_name(&self.name)?;
        self.host = read_host("host", &self.host)?;
        match refused(self.address, self.port) {
            Some(why) => Err(Error::invalid("address", why)),
            None => Ok(self),
        }
    }

    fn describe(&self) -> Value {
        json!(self)
    }

    fn warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if !self.gate {
            warnings.push(format!(
                "Everyone on the internet can open {}:{} at {}.",
                self.address, self.port, self.host
            ));
        }
        if self.scheme == Scheme::Https {
            warnings.push(format!("Podnest does not check the certificate of {}.", self.address));
        }
        warnings
    }
}

/// Fails if somebody else has the name, or would lose something to it.
async fn check_free(tx: &WriteTx, host: &str) -> Result<()> {
    let db = &**tx;
    let refuse = |message: String| Err(Error::invalid("host", message));
    // It would get the sign-ins that are still sent there.
    if dashboard_names(db).await?.iter().any(|name| name == host) {
        return refuse("This is or was the address of the dashboard.".to_owned());
    }
    if has(db, host).await? {
        return refuse(format!("{host} already leads to another program."));
    }
    let first = crate::instance_team(db).await?;
    for row in domains::Entity::find().all(db).await? {
        let same = row.host == host;
        if !same && !star_covers(&row.host, host) {
            continue;
        }
        let own = Found::find(db, &row.service_id).await?.place.project.team_id == first;
        // A domain that only waits says nothing about whose the name is.
        if (same && (own || row.status == ACTIVE)) || (!same && !own && row.status == ACTIVE) {
            return refuse(format!("{} is already in use by an app on this Podnest.", row.host));
        }
    }
    Ok(())
}

/// Leads a domain to a program that Podnest does not run.
#[derive(Serialize, Deserialize)]
pub struct CreateOutsideSite {
    id: String,
    #[serde(flatten)]
    pub site: OutsideSite,
}

impl CreateOutsideSite {
    pub fn new(site: OutsideSite) -> Self {
        Self { id: new_id(ID), site }
    }
}

register_action!(CreateOutsideSite);

#[async_trait]
impl Action for CreateOutsideSite {
    const NAME: &'static str = "outside_sites.create";
    const PERMISSION: &'static str = "system.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        owner_only(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let site = self.site.clone().checked()?;
        check_free(tx, &site.host).await?;
        if all(&**tx).await?.len() >= MOST_SITES {
            return Err(Error::conflict(format!("At most {MOST_SITES} of these are possible.")));
        }
        Ok(Change { after: site.describe(), warnings: site.warnings(), ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let site = self.site.clone().checked()?;
        put(tx, KEY, &self.id, Some(&site)).await?;
        tell_engine(cx, tx, &self.id).await?;
        let undo = Undo::Run {
            action: DeleteOutsideSite::NAME,
            args: json!({ "id": self.id }),
            expects: site.describe(),
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Changes where a domain leads or who gets in. The domain itself stays. What is missing stays too.
#[derive(Default, Serialize, Deserialize)]
pub struct ChangeOutsideSite {
    pub id: String,
    pub name: Option<String>,
    pub scheme: Option<Scheme>,
    pub address: Option<Ipv4Addr>,
    pub port: Option<u16>,
    pub gate: Option<bool>,
}

register_action!(ChangeOutsideSite);

impl ChangeOutsideSite {
    fn changed(&self, now: OutsideSite) -> Result<OutsideSite> {
        OutsideSite {
            name: self.name.clone().unwrap_or(now.name),
            host: now.host,
            scheme: self.scheme.unwrap_or(now.scheme),
            address: self.address.unwrap_or(now.address),
            port: self.port.unwrap_or(now.port),
            gate: self.gate.unwrap_or(now.gate),
        }
        .checked()
    }
}

#[async_trait]
impl Action for ChangeOutsideSite {
    const NAME: &'static str = "outside_sites.change";
    const PERMISSION: &'static str = "system.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        owner_only(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let now = find(tx, &self.id).await?;
        let before = now.describe();
        let after = self.changed(now)?;
        Ok(Change { before, after: after.describe(), warnings: after.warnings() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let old = find(tx, &self.id).await?;
        let new = self.changed(old.clone())?;
        put(tx, KEY, &self.id, Some(&new)).await?;
        tell_engine(cx, tx, &self.id).await?;
        let args = json!({
            "id": self.id,
            "name": old.name,
            "scheme": old.scheme,
            "address": old.address,
            "port": old.port,
            "gate": old.gate,
        });
        let undo = Undo::Run { action: Self::NAME, args, expects: new.describe() };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Removes the domain. The program itself stays as it is.
#[derive(Serialize, Deserialize)]
pub struct DeleteOutsideSite {
    pub id: String,
}

register_action!(DeleteOutsideSite);

#[async_trait]
impl Action for DeleteOutsideSite {
    const NAME: &'static str = "outside_sites.delete";
    const PERMISSION: &'static str = "system.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        owner_only(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let site = find(tx, &self.id).await?;
        let warnings = vec![format!("Visitors of {} no longer reach the program.", site.host)];
        Ok(Change { before: site.describe(), warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let site = find(tx, &self.id).await?;
        put(tx, KEY, &self.id, None::<&OutsideSite>).await?;
        put(tx, STATE, &self.id, None::<&State>).await?;
        tell_engine(cx, tx, &self.id).await?;
        let mut args = site.describe();
        args["id"] = json!(self.id);
        let undo = Undo::Run { action: CreateOutsideSite::NAME, args, expects: Value::Null };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}
