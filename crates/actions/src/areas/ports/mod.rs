//! Ports of the server that lead to an app, for what is not a website, such as a game or a mail
//! server.
//!
//! They belong to the app and not to one version of it, and only the live version has them. They
//! are in `settings` and not in `services.settings`, so that a copy or a preview does not ask for the
//! same ports.

#[cfg(test)]
mod tests;

use std::{collections::BTreeSet, net::IpAddr};

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{databases, servers, service_servers, services, settings},
    kinds::{EnvironmentKind, ServiceKind},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter,
        sea_query::OnConflict,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        backups::refuse_while_going_back,
        deploys::restart_later,
        gate, host_network,
        moves::is_moving,
        services::{Found, Reach, most_copies},
        site_rules,
    },
    instance_team, register_action,
};

/// The setting with the ports of an app, followed by the ID of its service.
const KEY: &str = "ports:";
/// The same for why `engine` could not open them.
const PROBLEM: &str = "ports_problem:";
const MOST: usize = 50;
/// Where the search for a free port starts.
const FIRST: u16 = 20_000;
/// Below are the ports of the server's own programs.
const OWN_BELOW: u16 = 1024;
/// SSH, and Caddy with all websites.
const NEVER: [u16; 3] = [22, 80, 443];

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum PortProtocol {
    #[default]
    Tcp,
    Udp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
pub struct AppPort {
    /// The port of the server.
    pub server: u16,
    /// The port that the app listens on.
    pub container: u16,
    pub protocol: PortProtocol,
    /// Whether only the server itself can reach it, such as over an SSH tunnel. Otherwise everybody
    /// can. Left out if not, as in everything saved before there was a choice.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_only: bool,
    /// The one address of the server where the port is open, such as its address in a VPN.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>)]
    pub address: Option<IpAddr>,
}

/// The ports of an app.
pub async fn of(db: &impl ConnectionTrait, service_id: &str) -> Result<Vec<AppPort>> {
    let Some(value) = get(db, KEY, service_id).await? else { return Ok(Vec::new()) };
    let mut ports: Vec<AppPort> = serde_json::from_value(value).internal()?;
    for port in &mut ports {
        port.local_only &= port.address.is_none();
    }
    Ok(ports)
}

/// How ports are saved. A version of Podnest from before there were addresses does not see them. If
/// an update goes back to one, it must close such a port to others, and not open it to everyone.
fn saved(ports: &[AppPort]) -> Value {
    let closed =
        |port: &AppPort| AppPort { local_only: port.local_only || port.address.is_some(), ..*port };
    json!(ports.iter().map(closed).collect::<Vec<_>>())
}

/// Why the app runs without its ports.
pub async fn problem(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<String>> {
    Ok(get(db, PROBLEM, service_id).await?.and_then(|value| value.as_str().map(str::to_owned)))
}

/// Only for `engine`.
pub async fn save_problem(tx: &WriteTx, service_id: &str, problem: Option<&str>) -> Result<()> {
    put(tx, PROBLEM, service_id, problem.map(|text| json!(text))).await
}

async fn get(db: &impl ConnectionTrait, place: &str, id: &str) -> Result<Option<Value>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(format!("{place}{id}")));
    Ok(row.one(db).await?.and_then(|row| row.value).map(|value| value.0))
}

async fn put(tx: &WriteTx, place: &str, id: &str, value: Option<Value>) -> Result<()> {
    let key = format!("{place}{id}");
    let Some(value) = value else {
        let row = settings::Entity::delete_many().filter(settings::Column::Key.eq(key));
        row.exec(&**tx).await?;
        return Ok(());
    };
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key),
        value: Set(Some(Json(value))),
        ..Default::default()
    })
    .on_conflict(
        OnConflict::column(settings::Column::Key).update_column(settings::Column::Value).to_owned(),
    )
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}

/// The ports of a server that others have, also those in the bin, because they get them back when
/// they are restored. Those of Compose projects are only known to Docker.
pub async fn taken(
    db: &impl ConnectionTrait,
    server_id: &str,
    but: &str,
) -> Result<BTreeSet<(u16, PortProtocol)>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let mut all: Vec<(String, u16, PortProtocol)> = Vec::new();
    for row in rows.all(db).await? {
        let (Some(id), Some(value)) = (row.key.strip_prefix(KEY), row.value) else { continue };
        let ports: Vec<AppPort> = serde_json::from_value(value.0).internal()?;
        all.extend(ports.into_iter().map(|port| (id.to_owned(), port.server, port.protocol)));
    }
    let open = databases::Entity::find().filter(databases::Column::PublicPort.is_not_null());
    all.extend(open.all(db).await?.into_iter().filter_map(|row| {
        let port = row.public_port?.try_into().ok()?;
        Some((row.service_id, port, PortProtocol::Tcp))
    }));
    all.retain(|(id, ..)| id != but);
    let here = services::Entity::find()
        .filter(services::Column::ServerId.eq(server_id))
        .filter(services::Column::Id.is_in(all.iter().map(|(id, ..)| id)))
        .all(db)
        .await?;
    let here: BTreeSet<_> = here.into_iter().map(|service| service.id).collect();
    all.retain(|(id, ..)| here.contains(id));
    Ok(all.into_iter().map(|(_, port, protocol)| (port, protocol)).collect())
}

/// Fails if an app cannot have its ports on another server.
pub async fn check_move(db: &impl ConnectionTrait, app: &Found, server_id: &str) -> Result<()> {
    let ports = of(db, &app.service.id).await?;
    if ports.is_empty() {
        return Ok(());
    }
    if let Some((port, address)) = ports.iter().find_map(|port| Some((port, port.address?))) {
        return Err(Error::conflict(format!(
            "Port {} of this app is open only at {address}, an address of its server now. Choose \
             something else for the port first.",
            port.server
        )));
    }
    let taken = taken(db, server_id, &app.service.id).await?;
    check(db, app, server_id, &ports, &taken).await
}

/// Fails for an address that is not one of a server, or that has a choice of its own.
fn check_address(address: IpAddr, local_only: bool) -> Result<()> {
    let wrong = |message: &str| Err(Error::invalid("ports", message));
    let plain = address.to_canonical();
    if local_only {
        return wrong("A port is open either to only this server or at one address, not both.");
    }
    if plain.is_loopback() {
        return wrong("This is the server itself. Choose \"Only this server\" instead.");
    }
    if plain.is_unspecified() {
        return wrong("This means every address. Choose \"Everyone\" instead.");
    }
    let of_one_network = match address {
        IpAddr::V4(address) => address.is_link_local() || address.is_broadcast(),
        // Docker takes such an address only with the name of a network card.
        IpAddr::V6(address) => {
            address.is_unicast_link_local() || address.to_ipv4_mapped().is_some()
        }
    };
    if plain.is_multicast() || of_one_network {
        return wrong("This cannot be an address of the server.");
    }
    Ok(())
}

/// Whether the internet has no way to this address by itself. A cloud provider can still send the
/// visitors of a public address to a private one.
fn is_private(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => {
            let [a, b, ..] = address.octets();
            // The second part is for the networks of providers. Tailscale uses it too.
            address.is_private() || (a == 100 && (64..128).contains(&b))
        }
        IpAddr::V6(address) => address.is_unique_local(),
    }
}

/// Fails for a port that this app cannot have on this server.
async fn check(
    db: &impl ConnectionTrait,
    app: &Found,
    server_id: &str,
    ports: &[AppPort],
    taken: &BTreeSet<(u16, PortProtocol)>,
) -> Result<()> {
    let wrong = |message: String| Err(Error::invalid("ports", message));
    let server = servers::Entity::find_by_id(server_id).one(db).await?;
    let server = server.ok_or_else(|| Error::not_found("server"))?;
    for port in ports {
        let number = port.server;
        if NEVER.contains(&number) || server.port == Some(number.into()) {
            return wrong(format!(
                "The server needs its port {number} itself, for websites or for SSH."
            ));
        }
        if taken.contains(&(number, port.protocol)) {
            return wrong(format!(
                "Another app or database on this server already uses the port {number}."
            ));
        }
    }
    if ports.iter().any(|port| port.server < OWN_BELOW) {
        let owner = match server.team_id {
            Some(team_id) => team_id,
            None => instance_team(db).await?,
        };
        if owner != app.place.project.team_id {
            return wrong(format!(
                "Only the team that owns the server can open ports below {OWN_BELOW}."
            ));
        }
    }
    Ok(())
}

/// A port as a person asks for it.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WantedPort {
    /// The port that the app listens on.
    pub container: u16,
    /// The port of the server. Empty picks a free one.
    #[serde(default)]
    pub server: Option<u16>,
    #[serde(default)]
    pub protocol: PortProtocol,
    /// Whether only the server itself can reach it, such as over an SSH tunnel. Otherwise everybody
    /// can.
    #[serde(default)]
    pub local_only: bool,
    /// Opens the port only at this address of the server, such as `100.101.102.103` in a VPN. Not
    /// together with `local_only`.
    #[serde(default)]
    #[schema(value_type = Option<String>)]
    pub address: Option<IpAddr>,
}

/// Replaces all ports of an app. A running app restarts at once, so that a closed port is closed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SetPorts {
    pub service_id: String,
    pub ports: Vec<WantedPort>,
}

register_action!(SetPorts);

fn describe(ports: &[AppPort]) -> Value {
    json!({ "ports": ports })
}

impl SetPorts {
    /// The app and what it gets.
    async fn ports(&self, tx: &WriteTx) -> Result<(Found, Vec<AppPort>)> {
        let app = Found::find_active(&**tx, &self.service_id).await?;
        if app.service.kind != ServiceKind::App {
            return Err(Error::conflict(
                "Only apps get their ports here. A database is opened under Public access, and a \
                 Compose project has its ports in its file.",
            ));
        }
        let wrong = |message: &str| Err(Error::invalid("ports", message));
        if self.ports.len() > MOST {
            return wrong("An app can have at most 50 ports.");
        }
        let id = &self.service_id;
        let mut taken = taken(&**tx, &app.service.server_id, id).await?;
        let others = taken.clone();
        let mut ports = Vec::new();
        for wanted in self.ports.iter().filter(|wanted| wanted.server.is_some()) {
            taken.insert((wanted.server.unwrap_or_default(), wanted.protocol));
        }
        for wanted in &self.ports {
            let protocol = wanted.protocol;
            let free = || (FIRST..=u16::MAX).find(|port| !taken.contains(&(*port, protocol)));
            let server = wanted.server.or_else(free);
            let server =
                server.ok_or_else(|| Error::conflict("No port is free on this server."))?;
            if wanted.container == 0 || server == 0 {
                return wrong("A port is a number from 1 to 65535.");
            }
            taken.insert((server, protocol));
            let WantedPort { container, local_only, address, .. } = *wanted;
            if let Some(address) = address {
                check_address(address, local_only)?;
            }
            ports.push(AppPort { server, container, protocol, local_only, address });
        }
        ports.sort_unstable();
        for (n, port) in ports.iter().enumerate() {
            let twice = |other: &AppPort| {
                other.protocol == port.protocol
                    && (other.server == port.server || other.container == port.container)
            };
            if ports[..n].iter().any(twice) {
                return wrong("Each port can be there only once.");
            }
        }
        if !ports.is_empty() {
            host_network::refuse(
                &**tx,
                id,
                "This app is in the server's own network, so it opens its ports by itself.",
            )
            .await?;
            if most_copies(&app.service.settings.0) > 1 {
                return Err(Error::conflict(
                    "This app has several copies, and only one program can have a port. Set it to \
                     one copy in its settings first.",
                ));
            }
            // A preview can hold a stranger's code.
            if app.place.environment.kind == EnvironmentKind::Preview {
                return Err(Error::conflict("A preview cannot have ports of the server."));
            }
            let copies = service_servers::Column::ServiceId.eq(id);
            if service_servers::Entity::find().filter(copies).one(&**tx).await?.is_some() {
                return Err(Error::conflict(
                    "This app runs on several servers, so it cannot have ports of one of them.",
                ));
            }
        }
        check(&**tx, &app, &app.service.server_id, &ports, &others).await?;
        Ok((app, ports))
    }
}

#[async_trait]
impl Action for SetPorts {
    const NAME: &'static str = "ports.set";
    const PERMISSION: &'static str = "services.update";
    /// Everybody on the internet can then talk to the app.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        refuse_while_going_back(&**tx, &self.service_id).await?;
        if is_moving(&**tx, &self.service_id).await? {
            return Err(Error::conflict("This app is moving to another server. Try again then."));
        }
        let (app, ports) = self.ports(tx).await?;
        let before = of(&**tx, &self.service_id).await?;
        let mut warnings = Vec::new();
        if ports != before {
            warnings.push("A running app restarts now, so it is away for a moment.".to_owned());
        }
        let open = numbers(&ports, everyone);
        if let Some(open) = &open {
            warnings.push(format!(
                "Everyone on the internet can reach {open}, also past the server's own firewall. \
                 Podnest does not encrypt what goes through."
            ));
        }
        if let Some(some) = numbers(&ports, |port| port.address.is_some() && !everyone(port)) {
            warnings.push(format!(
                "Everyone in the network of that address can reach {some}. Some cloud providers \
                 also send visitors from the internet to a private address of the server."
            ));
        }
        if let Some(local) = numbers(&ports, |port| port.local_only) {
            warnings.push(format!(
                "Only the server itself can reach {local}, and so can everyone who may sign in to \
                 it over SSH."
            ));
        }
        if !ports.is_empty() {
            warnings.push(
                "From now on, each new version makes a short pause when it goes live, because only \
                 one version at a time can have a port."
                    .to_owned(),
            );
        }
        if let Some(open) = &open {
            let id = &app.service.id;
            let rules = site_rules::read(&**tx, id).await?;
            let guarded = gate::is_on(&**tx, id).await?
                || rules != site_rules::Shown::default()
                || site_rules::login_of(&**tx, id).await?.is_some();
            if Reach::of(&app.service) != Reach::Public {
                warnings.push(format!(
                    "This app is set so that visitors cannot open it. Everyone can still reach \
                     {open}."
                ));
            }
            if guarded {
                warnings.push(format!(
                    "The login page, the password and the IP rules of its website do not guard \
                     {open}. Do not open the port of the website itself."
                ));
            }
        }
        Ok(Change { before: describe(&before), after: describe(&ports), warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (app, ports) = self.ports(tx).await?;
        let before = of(&**tx, &self.service_id).await?;
        let value = (!ports.is_empty()).then(|| saved(&ports));
        put(tx, KEY, &self.service_id, value).await?;
        if ports != before {
            save_problem(tx, &self.service_id, None).await?;
            restart_later(cx, tx, &app.service).await?;
        }
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": self.service_id, "ports": before }),
            expects: describe(&ports),
        };
        Ok((Ref { id: self.service_id.clone() }, undo))
    }
}

/// Whether everyone on the internet can reach the port.
fn everyone(port: &AppPort) -> bool {
    !port.local_only && !port.address.is_some_and(is_private)
}

/// The ports of one kind in words, such as `ports 25565, 25566`.
fn numbers(ports: &[AppPort], kind: impl Fn(&AppPort) -> bool) -> Option<String> {
    // A game often has the same number for TCP and UDP.
    let all: BTreeSet<(u16, Option<IpAddr>)> =
        ports.iter().filter(|port| kind(port)).map(|port| (port.server, port.address)).collect();
    let word = if all.len() == 1 { "port" } else { "ports" };
    let all: Vec<_> = all
        .iter()
        .map(|(port, address)| match address {
            Some(address) => format!("{port} (at {address})"),
            None => port.to_string(),
        })
        .collect();
    (!all.is_empty()).then(|| format!("{word} {}", all.join(", ")))
}

/// The ports of an app that everyone can reach, in words. Whatever closes an app to visitors has to
/// name them, because it does not close them.
pub async fn open_to_everyone(
    db: &impl ConnectionTrait,
    service_id: &str,
) -> Result<Option<String>> {
    Ok(numbers(&of(db, service_id).await?, everyone))
}

/// What to say when a guard for the website of an app is switched on.
pub async fn unguarded(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<String>> {
    // Also one that is open only in a VPN: its people do not pass the guard either.
    let open = numbers(&of(db, service_id).await?, |port| !port.local_only);
    Ok(open.map(|open| format!("It does not guard {open}, which this app opens on the server.")))
}
