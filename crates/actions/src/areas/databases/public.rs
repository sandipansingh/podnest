//! Opening a database to the internet, and closing it again.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
};

use podnest_core::SecretBox;
use podnest_db::entities::certificates;
use podnest_integrations::databases::Tls;
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, DnType, ExtendedKeyUsagePurpose, IsCa,
    KeyPair, KeyUsagePurpose,
};
use x509_parser::{
    pem::Pem,
    prelude::{FromDer, GeneralName, X509Certificate},
};

use super::*;
use crate::areas::{
    domains::read_host,
    ports::{PortProtocol, taken},
    site_rules::addresses,
};
use crate::instance_team;

/// Below are the ports of the server's own programs.
const PORTS: std::ops::RangeInclusive<i64> = 1024..=65_535;
/// Where the search for a free port starts.
const FIRST_PORT: i64 = 20_000;
/// The end of the year 2099. Nobody has to replace it, because only this database uses it.
const LAST_YEAR: i32 = 2099;
/// A list of addresses changes the firewall of the server, with full rights there.
pub const LIST_PERMISSION: &str = "servers.database_addresses";

#[derive(Serialize, Deserialize)]
pub struct SetPublicAccess {
    pub id: String,
    pub enabled: bool,
    /// Empty picks a free one.
    pub port: Option<i64>,
    /// Empty means on, if this kind of database can.
    pub tls: Option<bool>,
    /// The dashboard's domain. Programs use it if the server has no address of its own.
    #[serde(default)]
    pub dashboard: Option<String>,
    /// Only these addresses and ranges get in. Everybody, if there is none. `None` keeps what it is.
    #[serde(default)]
    pub allowed: Option<Vec<String>>,
}

register_action!(SetPublicAccess);

/// What the database gets.
struct Access {
    port: Option<i64>,
    tls: bool,
    can_tls: bool,
    tls_only: bool,
    allowed: Vec<String>,
}

impl SetPublicAccess {
    async fn access(&self, tx: &WriteTx, found: &Found) -> Result<Access> {
        folder::must_be_a_server(&found.database, "opened to the internet")?;
        let engine = input::engine(&found.database.engine)?;
        let (can_tls, tls_only) = (engine.supports_tls(), engine.refuses_plain());
        let allowed = match &self.allowed {
            Some(new) => addresses("allowed_addresses", new)?,
            None => Settings::read(&found.service)?.allowed,
        };
        if !self.enabled {
            return Ok(Access { port: None, tls: false, can_tls, tls_only, allowed });
        }
        if self.tls == Some(true) && !can_tls {
            let message = "This kind of database cannot encrypt its connections.";
            return Err(Error::invalid("tls", message));
        }
        let others: BTreeSet<i64> = taken(&**tx, &found.service.server_id, &found.service.id)
            .await?
            .into_iter()
            .filter(|(_, protocol)| *protocol == PortProtocol::Tcp)
            .map(|(port, _)| port.into())
            .collect();
        let port = match self.port.or(found.database.public_port) {
            Some(port) if !PORTS.contains(&port) => {
                let message = "The port must be between 1024 and 65535.";
                return Err(Error::invalid("port", message));
            }
            Some(port) if others.contains(&port) => {
                let message = "Another app or database on this server already uses this port.";
                return Err(Error::invalid("port", message));
            }
            Some(port) => port,
            None => (FIRST_PORT..=*PORTS.end())
                .find(|port| !others.contains(port))
                .ok_or_else(|| Error::conflict("No port is free on this server."))?,
        };
        Ok(Access {
            port: Some(port),
            tls: self.tls.unwrap_or(can_tls),
            can_tls,
            tls_only,
            allowed,
        })
    }
}

fn describe(port: Option<i64>, tls: bool, allowed: &[String]) -> Value {
    let mut all = json!({ "public": port.is_some(), "port": port, "tls": tls });
    if !allowed.is_empty() {
        all["allowed_addresses"] = json!(allowed);
    }
    all
}

async fn needs_for_list(db: &impl ConnectionTrait) -> Result<Vec<(String, Target)>> {
    let team_id = instance_team(db).await?;
    let target =
        Target { team_id, project_id: None, environment_id: None, kind: "server", id: None };
    Ok(vec![(LIST_PERMISSION.to_owned(), target)])
}

/// What somebody needs to move a service to another server. The list of an open database changes the
/// firewall there too.
pub(in crate::areas) async fn needs_to_move(
    db: &impl ConnectionTrait,
    service: &services::Model,
) -> Result<Vec<(String, Target)>> {
    if service.kind != ServiceKind::Database || Settings::read(service)?.allowed.is_empty() {
        return Ok(Vec::new());
    }
    let open = databases::Entity::find()
        .filter(databases::Column::ServiceId.eq(&service.id))
        .filter(databases::Column::PublicPort.is_not_null());
    if open.one(db).await?.is_some() { needs_for_list(db).await } else { Ok(Vec::new()) }
}

/// The open ports of a server's databases that only some addresses may reach, with these addresses.
pub async fn limited_ports(
    db: &impl ConnectionTrait,
    server_id: &str,
) -> Result<BTreeMap<u16, Vec<String>>> {
    let all = services::Entity::find()
        .filter(services::Column::ServerId.eq(server_id))
        .filter(services::Column::Kind.eq(ServiceKind::Database))
        .filter(services::Column::DeletedAt.is_null())
        .all(db)
        .await?;
    let mut lists = BTreeMap::new();
    for service in all {
        let allowed = Settings::read(&service)?.allowed;
        if !allowed.is_empty() {
            lists.insert(service.id, allowed);
        }
    }
    let mut limited = BTreeMap::new();
    if lists.is_empty() {
        return Ok(limited);
    }
    let open = databases::Entity::find()
        .filter(databases::Column::ServiceId.is_in(lists.keys()))
        .filter(databases::Column::PublicPort.is_not_null())
        .all(db)
        .await?;
    for database in open {
        if let (Some(port), Some(allowed)) =
            (database.public_port, lists.remove(&database.service_id))
        {
            limited.insert(u16::try_from(port).internal()?, allowed);
        }
    }
    Ok(limited)
}

#[async_trait]
impl Action for SetPublicAccess {
    const NAME: &'static str = "databases.set_public_access";
    const PERMISSION: &'static str = "databases.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find_active(&**tx, &self.id).await?.target())
    }

    /// Everybody who may change the database may close it. Whoever changes its list, or gives a port to
    /// one that has a list, needs the permission of the first team.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let found = find_active(&**tx, &self.id).await?;
        let Access { port, allowed, .. } = self.access(tx, &found).await?;
        let same_list = Settings::read(&found.service)?.allowed == allowed;
        let same_port = port.is_none() || port == found.database.public_port;
        if same_list && (same_port || allowed.is_empty()) {
            return Ok(Vec::new());
        }
        needs_for_list(&**tx).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = find_active(&**tx, &self.id).await?;
        let Access { port, tls, can_tls, tls_only, allowed } = self.access(tx, &found).await?;
        let mut warnings = Vec::new();
        if (port, tls) != (found.database.public_port, found.database.tls) {
            warnings.push("The database restarts, so apps lose it for a moment.".to_owned());
        }
        if port.is_some() && !allowed.is_empty() {
            warnings.push(format!(
                "Only these addresses can then connect from outside this server: {}.",
                allowed.join(", ")
            ));
        } else if port.is_some() {
            warnings.push(
                "Anyone on the internet can then try to sign in, also past the server's own \
                 firewall."
                    .to_owned(),
            );
        } else {
            warnings.push("Programs outside this server can no longer reach it.".to_owned());
        }
        if port.is_some() && !tls {
            let end = if can_tls { "" } else { ", because this kind of database cannot do that" };
            warnings
                .push(format!("The password and all data are not encrypted on their way{end}."));
        }
        if port.is_some() && tls && !tls_only {
            warnings.push(
                "This kind of database also lets programs in that do not ask for encryption. Set \
                 it in every program that connects from outside, such as with ssl-mode=VERIFY_CA for \
                 MySQL."
                    .to_owned(),
            );
        }
        Ok(Change {
            before: describe(
                found.database.public_port,
                found.database.tls,
                &Settings::read(&found.service)?.allowed,
            ),
            after: describe(port, tls, &allowed),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let found = find_active(&**tx, &self.id).await?;
        let Access { port, tls, allowed, .. } = self.access(tx, &found).await?;
        if tls && certificate(&**tx, &found.service.id).await?.is_none() {
            let names = names(&**tx, &found, self.dashboard.as_deref()).await?;
            make_certificate(cx, tx, &found, names).await?;
        }
        let Found { service, database, .. } = found;
        let mut settings = Settings::read(&service)?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({
                "id": self.id,
                "enabled": database.public_port.is_some(),
                "port": database.public_port,
                "tls": database.tls,
                "allowed": settings.allowed,
            }),
            expects: describe(port, tls, &allowed),
        };
        settings.allowed = allowed;
        let service = settings.save(tx, service).await?;
        let mut row = database.into_active_model();
        row.public_port = Set(port);
        row.tls = Set(tls);
        row.update(&**tx).await?;
        apply_later(cx, tx, &service).await?;
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// The table also holds the certificates that people add for their sites, under names that they
/// choose. So a database finds its own by the ID, which nobody can choose.
fn certificate_id(service_id: &str) -> String {
    format!("crt_{}", service_id.trim_start_matches("svc_"))
}

/// What the list of a team's certificates can leave out.
fn certificate_name(service_id: &str) -> String {
    format!("database:{service_id}")
}

pub async fn certificate(
    db: &impl ConnectionTrait,
    service_id: &str,
) -> Result<Option<certificates::Model>> {
    Ok(certificates::Entity::find_by_id(certificate_id(service_id)).one(db).await?)
}

/// With its key, for the engines.
pub fn open_certificate(secrets: &SecretBox, row: &certificates::Model) -> Result<Tls> {
    let key = secrets.open(row.key_sealed.as_str(), &key_place(&row.id))?;
    Ok(Tls { cert: row.chain.clone(), key: Secret::from(String::from_utf8(key).internal()?) })
}

fn key_place(certificate_id: &str) -> String {
    format!("certificates.key:{certificate_id}")
}

/// The names that a new certificate is good for: the one for apps, and the address that people see.
async fn names(
    db: &impl ConnectionTrait,
    found: &Found,
    dashboard: Option<&str>,
) -> Result<Vec<String>> {
    let server = servers::Entity::find_by_id(&found.service.server_id).one(db).await?;
    let host = server.and_then(|server| server.host).or(dashboard.map(Into::into));
    let mut names = vec![found.service.slug.clone()];
    // A certificate cannot hold everything that works as an address at home, such as `localhost`.
    names.extend(host.and_then(|host| read_address("address", &host).ok()));
    Ok(names)
}

/// A domain or an IP address.
fn read_address(field: &str, text: &str) -> Result<String> {
    let text = text.trim();
    match text.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
        Ok(ip) => Ok(ip.to_string()),
        Err(_) => read_host(field, text),
    }
}

/// A certificate for these names, with the one of its own small authority below it. Whoever has that
/// one can check that they talk to this database. A public authority would need a name of its own for
/// every database. The authority's key is thrown away, so it never signs anything else.
pub fn new_tls(names: Vec<String>) -> Result<Tls> {
    let years = |params: &mut CertificateParams| {
        params.not_before = rcgen::date_time_ymd(2026, 1, 1);
        params.not_after = rcgen::date_time_ymd(LAST_YEAR, 12, 31);
    };
    let name = names.first().cloned().unwrap_or_default();
    let mut root = CertificateParams::new(Vec::new()).internal()?;
    years(&mut root);
    root.distinguished_name.push(DnType::CommonName, format!("{name} authority"));
    root.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    root.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let root = CertifiedIssuer::self_signed(root, KeyPair::generate().internal()?).internal()?;

    let mut own = CertificateParams::new(names).internal()?;
    years(&mut own);
    own.distinguished_name.push(DnType::CommonName, name);
    own.is_ca = IsCa::ExplicitNoCa;
    own.use_authority_key_identifier_extension = true;
    own.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    own.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let key = KeyPair::generate().internal()?;
    let own = own.signed_by(&key, &root).internal()?;
    Ok(Tls { cert: format!("{}{}", own.pem(), root.pem()), key: Secret::from(key.serialize_pem()) })
}

/// What a program needs to check a database: the last one of its chain. Older databases have only one,
/// which signed itself.
pub(super) fn to_trust(chain: &str) -> String {
    let last = chain.rfind("-----BEGIN CERTIFICATE-----").unwrap_or_default();
    chain[last..].to_owned()
}

/// The names that the certificate of a database is good for.
pub(super) fn names_in(chain: &str) -> Vec<String> {
    let Some(Ok(pem)) = Pem::iter_from_buffer(chain.as_bytes()).next() else { return Vec::new() };
    let Ok((_, certificate)) = X509Certificate::from_der(&pem.contents) else { return Vec::new() };
    let Ok(Some(found)) = certificate.subject_alternative_name() else { return Vec::new() };
    let names = found.value.general_names.iter().filter_map(|name| match name {
        GeneralName::DNSName(name) => Some((*name).to_owned()),
        GeneralName::IPAddress(ip) => match ip.len() {
            4 => <[u8; 4]>::try_from(*ip).ok().map(|ip| IpAddr::from(ip).to_string()),
            _ => <[u8; 16]>::try_from(*ip).ok().map(|ip| IpAddr::from(ip).to_string()),
        },
        _ => None,
    });
    names.collect()
}

/// Takes the place of the one it had, if it had one.
async fn make_certificate(cx: &Cx, tx: &WriteTx, found: &Found, names: Vec<String>) -> Result<()> {
    let id = certificate_id(&found.service.id);
    let Tls { cert, key } = new_tls(names)?;
    let sealed = cx.secrets.seal(key.expose().as_bytes(), &key_place(&id))?;
    certificates::Entity::delete_by_id(&id).exec(&**tx).await?;
    certificates::Entity::insert(certificates::ActiveModel {
        id: Set(id),
        team_id: Set(found.project.team_id.clone()),
        name: Set(certificate_name(&found.service.id)),
        chain: Set(cert),
        key_sealed: Set(sealed.into()),
        expires_at: Set(rcgen::date_time_ymd(LAST_YEAR, 12, 31).unix_timestamp() * 1000),
    })
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}

/// Gives an open database another certificate, such as after the server got another address. Nothing
/// else does that, because programs may trust the one of now.
#[derive(Serialize, Deserialize)]
pub struct RenewCertificate {
    pub id: String,
    /// One more that programs use, such as a domain that points to the server.
    pub address: Option<String>,
    /// The dashboard's domain, as in `SetPublicAccess`.
    pub dashboard: Option<String>,
}

impl RenewCertificate {
    async fn names(&self, tx: &WriteTx, found: &Found) -> Result<Vec<String>> {
        let mut names = names(&**tx, found, self.dashboard.as_deref()).await?;
        if let Some(address) = &self.address {
            let address = read_address("address", address)?;
            if !names.contains(&address) {
                names.push(address);
            }
        }
        Ok(names)
    }
}

register_action!(RenewCertificate);

#[async_trait]
impl Action for RenewCertificate {
    const NAME: &'static str = "databases.renew_certificate";
    const PERMISSION: &'static str = "databases.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find_active(&**tx, &self.id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = find_active(&**tx, &self.id).await?;
        let old = match found.database.tls {
            true => certificate(&**tx, &self.id).await?,
            false => None,
        };
        let Some(old) = old else {
            return Err(Error::conflict("This database is not open to the internet with TLS."));
        };
        Ok(Change {
            before: json!({ "certificate_for": names_in(&old.chain) }),
            after: json!({ "certificate_for": self.names(tx, &found).await? }),
            warnings: vec![
                "Programs that check the certificate of now cannot connect until they get the new \
                 one. Download it afterwards."
                    .to_owned(),
                "The database restarts, so apps lose it for a moment.".to_owned(),
            ],
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let found = find_active(&**tx, &self.id).await?;
        let names = self.names(tx, &found).await?;
        make_certificate(cx, tx, &found, names).await?;
        upgrade::start_again(cx, tx, &self.id).await?;
        let reason = "The old certificate is gone. Make a new one again instead.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}
