//! Opening a database to the internet, and closing it again.

use podnest_core::SecretBox;
use podnest_db::entities::certificates;
use podnest_integrations::databases::Tls;
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair};

use super::*;

/// Below are the ports of the server's own programs.
const PORTS: std::ops::RangeInclusive<i64> = 1024..=65_535;
/// Where the search for a free port starts.
const FIRST_PORT: i64 = 20_000;
/// The end of the year 2099. Nobody has to replace it, because only this database uses it.
const LAST_YEAR: i32 = 2099;

#[derive(Serialize, Deserialize)]
pub struct SetPublicAccess {
    pub id: String,
    pub enabled: bool,
    /// Empty picks a free one.
    pub port: Option<i64>,
    /// Empty means on, if this kind of database can.
    pub tls: Option<bool>,
}

register_action!(SetPublicAccess);

/// What the database gets.
struct Access {
    port: Option<i64>,
    tls: bool,
    can_tls: bool,
    tls_only: bool,
}

impl SetPublicAccess {
    async fn access(&self, tx: &WriteTx, found: &Found) -> Result<Access> {
        folder::must_be_a_server(&found.database, "opened to the internet")?;
        let engine = input::engine(&found.database.engine)?;
        let (can_tls, tls_only) = (engine.supports_tls(), engine.refuses_plain());
        if !self.enabled {
            return Ok(Access { port: None, tls: false, can_tls, tls_only });
        }
        if self.tls == Some(true) && !can_tls {
            let message = "This kind of database cannot encrypt its connections.";
            return Err(Error::invalid("tls", message));
        }
        // Also those in the bin, because they get their port back when they are restored.
        let open = databases::Entity::find()
            .filter(databases::Column::PublicPort.is_not_null())
            .filter(databases::Column::Id.ne(&found.database.id))
            .all(&**tx)
            .await?;
        let here: Vec<_> = services::Entity::find()
            .filter(services::Column::ServerId.eq(&found.service.server_id))
            .filter(services::Column::Id.is_in(open.iter().map(|row| &row.service_id)))
            .all(&**tx)
            .await?
            .into_iter()
            .map(|service| service.id)
            .collect();
        let others: Vec<_> = open
            .iter()
            .filter(|row| here.contains(&row.service_id))
            .filter_map(|row| row.public_port)
            .collect();
        let port = match self.port.or(found.database.public_port) {
            Some(port) if !PORTS.contains(&port) => {
                let message = "The port must be between 1024 and 65535.";
                return Err(Error::invalid("port", message));
            }
            Some(port) if others.contains(&port) => {
                let message = "Another database on this server already uses this port.";
                return Err(Error::invalid("port", message));
            }
            Some(port) => port,
            None => (FIRST_PORT..=*PORTS.end())
                .find(|port| !others.contains(port))
                .ok_or_else(|| Error::conflict("No port is free on this server."))?,
        };
        Ok(Access { port: Some(port), tls: self.tls.unwrap_or(can_tls), can_tls, tls_only })
    }
}

fn describe(port: Option<i64>, tls: bool) -> Value {
    json!({ "public": port.is_some(), "port": port, "tls": tls })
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

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = find_active(&**tx, &self.id).await?;
        let Access { port, tls, can_tls, tls_only } = self.access(tx, &found).await?;
        let mut warnings = vec!["The database restarts, so apps lose it for a moment.".to_owned()];
        if port.is_some() {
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
            before: describe(found.database.public_port, found.database.tls),
            after: describe(port, tls),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let found = find_active(&**tx, &self.id).await?;
        let Access { port, tls, .. } = self.access(tx, &found).await?;
        if tls && certificate(&**tx, &found.service.id).await?.is_none() {
            make_certificate(cx, tx, &found).await?;
        }
        let Found { service, database, .. } = found;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({
                "id": self.id,
                "enabled": database.public_port.is_some(),
                "port": database.public_port,
                "tls": database.tls,
            }),
            expects: describe(port, tls),
        };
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

/// It is its own authority: whoever has the certificate can check that they talk to this database.
/// A public authority would need a name of its own for every database.
async fn make_certificate(cx: &Cx, tx: &WriteTx, found: &Found) -> Result<()> {
    let id = certificate_id(&found.service.id);
    let mut params = CertificateParams::new(vec![found.service.slug.clone()]).internal()?;
    params.distinguished_name.push(DnType::CommonName, &found.service.slug);
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.not_before = rcgen::date_time_ymd(2026, 1, 1);
    params.not_after = rcgen::date_time_ymd(LAST_YEAR, 12, 31);
    let expires_at = params.not_after.unix_timestamp() * 1000;
    let key = KeyPair::generate().internal()?;
    let chain = params.self_signed(&key).internal()?.pem();
    let sealed = cx.secrets.seal(key.serialize_pem().as_bytes(), &key_place(&id))?;
    certificates::Entity::insert(certificates::ActiveModel {
        id: Set(id),
        team_id: Set(found.project.team_id.clone()),
        name: Set(certificate_name(&found.service.id)),
        chain: Set(chain),
        key_sealed: Set(sealed.into()),
        expires_at: Set(expires_at),
    })
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}
