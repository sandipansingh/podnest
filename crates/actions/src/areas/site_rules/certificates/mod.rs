//! Certificates that people bring themselves, instead of the ones Podnest gets for each domain.
//!
//! One belongs to a team, and each domain says whether it uses it. The key is sealed, and only
//! `engine` opens it.

mod check;

use std::collections::BTreeSet;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret, clean_name, new_id, secret::for_sealing};
use podnest_db::{
    WriteTx,
    entities::{certificates, domains},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, QueryFilter,
    },
    values::Sealed,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use self::check::{Checked, check};
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        domains::{LOOK, tell_engine},
        gate::APPLY,
        services::Found,
    },
    register_action,
};

pub use check::{Facts, facts};

/// Databases keep their own certificates in the same table, with this and the ID of the service as
/// the name. People neither see nor change those here.
pub const OF_DATABASES: &str = "database:";

/// Adds a certificate. No domain uses it until somebody chooses it there.
#[derive(Serialize, Deserialize)]
pub struct CreateCertificate {
    id: String,
    pub team_id: String,
    pub name: String,
    /// The certificate of the domain, then those of who signed it, as PEM.
    pub chain: String,
    #[serde(with = "for_sealing")]
    key: Secret,
}

impl CreateCertificate {
    pub fn new(team_id: String, name: String, chain: String, key: Secret) -> Self {
        Self { id: new_id("crt"), team_id, name, chain, key }
    }
}

register_action!(CreateCertificate);

#[async_trait]
impl Action for CreateCertificate {
    const NAME: &'static str = "certificates.create";
    // Whoever may add domains may add certificates for them.
    const PERMISSION: &'static str = "domains.create";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(target_of(&self.team_id, &self.id))
    }

    async fn preview(&self, _tx: &WriteTx) -> Result<Change> {
        let checked = check(&self.chain, &self.key)?;
        let after = describe(&read_name(&self.name)?, &checked.chain, &checked.facts);
        Ok(Change { after, warnings: warnings(&checked), ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let checked = check(&self.chain, &self.key)?;
        in_time(cx, &checked.facts)?;
        let name = read_name(&self.name)?;
        let expects = describe(&name, &checked.chain, &checked.facts);
        certificates::Entity::insert(certificates::ActiveModel {
            id: Set(self.id.clone()),
            team_id: Set(self.team_id.clone()),
            name: Set(name),
            chain: Set(checked.chain),
            key_sealed: Set(seal(cx, &self.id, &checked.key)?),
            expires_at: Set(checked.facts.expires_at),
        })
        .exec_without_returning(&**tx)
        .await?;
        let args = json!({ "id": self.id });
        let undo = Undo::Run { action: DeleteCertificate::NAME, args, expects };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Brings a removed certificate back.
#[derive(Serialize, Deserialize)]
pub struct RestoreCertificate(CreateCertificate);

register_action!(RestoreCertificate);

#[async_trait]
impl Action for RestoreCertificate {
    const NAME: &'static str = "certificates.restore";
    const PERMISSION: &'static str = "domains.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        self.0.target(tx).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        self.0.preview(tx).await
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        self.0.apply(cx, tx).await
    }
}

/// Puts a newer certificate in the place of one, for every domain that uses it.
#[derive(Serialize, Deserialize)]
pub struct ReplaceCertificate {
    id: String,
    pub chain: String,
    #[serde(with = "for_sealing")]
    key: Secret,
}

impl ReplaceCertificate {
    pub fn new(id: String, chain: String, key: Secret) -> Self {
        Self { id, chain, key }
    }

    /// The new one, and the domains that get it.
    async fn checked(&self, tx: &WriteTx) -> Result<(Checked, Vec<domains::Model>)> {
        let checked = check(&self.chain, &self.key)?;
        let users = users(&**tx, &self.id).await?;
        match users.iter().find(|domain| !checked.facts.covers(&domain.host)) {
            Some(domain) => Err(not_for(&domain.host, &checked.facts, "chain")),
            None => Ok((checked, users)),
        }
    }
}

register_action!(ReplaceCertificate);

#[async_trait]
impl Action for ReplaceCertificate {
    const NAME: &'static str = "certificates.replace";
    const PERMISSION: &'static str = "domains.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = existing(&**tx, &self.id).await?;
        let (checked, _) = self.checked(tx).await?;
        Ok(Change {
            before: describe_row(&row),
            after: describe(&row.name, &checked.chain, &checked.facts),
            warnings: warnings(&checked),
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let old = existing(&**tx, &self.id).await?;
        let (checked, users) = self.checked(tx).await?;
        in_time(cx, &checked.facts)?;
        let expects = describe(&old.name, &checked.chain, &checked.facts);
        let undo = match open(cx, &old) {
            Ok(key) => {
                let before = Self { id: old.id.clone(), chain: old.chain.clone(), key };
                Undo::Run { action: Self::NAME, args: json!(before), expects }
            }
            Err(error) => {
                tracing::error!("the key of {} cannot be read: {error}", old.id);
                Undo::Impossible { reason: "The key before this could not be read.".to_owned() }
            }
        };
        let mut row = old.into_active_model();
        row.chain = Set(checked.chain);
        row.key_sealed = Set(seal(cx, &self.id, &checked.key)?);
        row.expires_at = Set(checked.facts.expires_at);
        row.update(&**tx).await?;
        let services: BTreeSet<&str> = users.iter().map(|user| &*user.service_id).collect();
        for service in services {
            let found = Found::find(&**tx, service).await?;
            tell_engine(cx, tx, APPLY, &found).await?;
            tell_engine(cx, tx, LOOK, &found).await?;
        }
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Removes a certificate that no domain uses.
#[derive(Serialize, Deserialize)]
pub struct DeleteCertificate {
    pub id: String,
}

register_action!(DeleteCertificate);

#[async_trait]
impl Action for DeleteCertificate {
    const NAME: &'static str = "certificates.delete";
    const PERMISSION: &'static str = "domains.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = existing(&**tx, &self.id).await?;
        let users: Vec<_> =
            users(&**tx, &self.id).await?.into_iter().map(|user| user.host).collect();
        if !users.is_empty() {
            let message = format!(
                "{} is still in use by {}. Choose another certificate there first.",
                row.name,
                users.join(", ")
            );
            return Err(Error::conflict(message));
        }
        Ok(Change { before: describe_row(&row), ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = existing(&**tx, &self.id).await?;
        let undo = match open(cx, &row) {
            Ok(key) => Undo::Run {
                action: RestoreCertificate::NAME,
                args: json!(CreateCertificate {
                    id: row.id.clone(),
                    team_id: row.team_id.clone(),
                    name: row.name.clone(),
                    chain: row.chain.clone(),
                    key,
                }),
                expects: Value::Null,
            },
            Err(error) => {
                tracing::error!("the key of {} cannot be read: {error}", row.id);
                Undo::Impossible { reason: "Its key could not be read.".to_owned() }
            }
        };
        certificates::Entity::delete_by_id(&row.id).exec(&**tx).await?;
        Ok((Ref { id: row.id }, undo))
    }
}

/// One that a person added. Those of databases count as not there.
pub async fn find(db: &impl ConnectionTrait, id: &str) -> Result<Option<certificates::Model>> {
    let row = certificates::Entity::find_by_id(id).one(db).await.internal()?;
    Ok(row.filter(|row| !row.name.starts_with(OF_DATABASES)))
}

/// Opens the key. Only `engine` and an undo need it.
pub fn open(cx: &Cx, row: &certificates::Model) -> Result<Secret> {
    let key = cx.secrets.open(row.key_sealed.as_str(), &place(&row.id))?;
    String::from_utf8(key).map(Secret::from).internal()
}

fn seal(cx: &Cx, id: &str, key: &Secret) -> Result<Sealed> {
    cx.secrets.seal(key.expose().as_bytes(), &place(id)).map(Sealed::from)
}

/// Where a certificate belongs, for the permission.
pub fn target_of(team_id: &str, id: &str) -> Target {
    Target {
        team_id: team_id.to_owned(),
        project_id: None,
        environment_id: None,
        kind: "certificate",
        id: Some(id.to_owned()),
    }
}

/// Whether a domain of this team can use it.
pub(crate) async fn check_for(
    db: &impl ConnectionTrait,
    id: &str,
    team_id: &str,
    host: &str,
) -> Result<()> {
    let row = find(db, id).await?.filter(|row| row.team_id == team_id);
    let row =
        row.ok_or_else(|| Error::invalid("certificate_id", "There is no such certificate."))?;
    let facts = facts(&row.chain)?;
    if facts.covers(host) { Ok(()) } else { Err(not_for(host, &facts, "certificate_id")) }
}

fn not_for(host: &str, facts: &Facts, field: &str) -> Error {
    let names = facts.names.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
    Error::invalid(field, format!("This certificate is not for {host}. It is for {names}."))
}

async fn users(db: &impl ConnectionTrait, id: &str) -> Result<Vec<domains::Model>> {
    let users = domains::Entity::find().filter(domains::Column::CertificateId.eq(id));
    users.all(db).await.internal()
}

async fn existing(db: &impl ConnectionTrait, id: &str) -> Result<certificates::Model> {
    find(db, id).await?.ok_or_else(|| Error::not_found("certificate"))
}

async fn target(tx: &WriteTx, id: &str) -> Result<Target> {
    Ok(target_of(&existing(&**tx, id).await?.team_id, id))
}

fn read_name(name: &str) -> Result<String> {
    let name = clean_name(name)?;
    if name.to_ascii_lowercase().starts_with(OF_DATABASES) {
        let message = format!("A name cannot start with {OF_DATABASES}");
        return Err(Error::invalid("name", message));
    }
    Ok(name)
}

fn in_time(cx: &Cx, facts: &Facts) -> Result<()> {
    let now = cx.clock.now_ms();
    if facts.expires_at <= now {
        let message = format!("This certificate ended on {}.", facts.last_day);
        return Err(Error::invalid("chain", message));
    }
    if facts.starts_at > now {
        return Err(Error::invalid("chain", "This certificate is not valid yet."));
    }
    Ok(())
}

fn warnings(checked: &Checked) -> Vec<String> {
    checked.warning.map(str::to_owned).into_iter().collect()
}

/// Caddy uses a certificate for every site whose name is in it, also if nobody chose it there.
pub(crate) async fn also_used(
    db: &impl ConnectionTrait,
    id: &str,
    team_id: &str,
    host: &str,
) -> Result<Vec<String>> {
    let Some(row) = find(db, id).await? else { return Ok(Vec::new()) };
    let facts = facts(&row.chain)?;
    let others = domains::Entity::find()
        .filter(domains::Column::Host.ne(host))
        .filter(domains::Column::CertificateId.is_null());
    let mut hosts = Vec::new();
    for domain in others.all(db).await.internal()? {
        if facts.covers(&domain.host)
            && Found::find(db, &domain.service_id).await?.place.project.team_id == team_id
        {
            hosts.push(domain.host);
        }
    }
    if hosts.is_empty() {
        return Ok(Vec::new());
    }
    Ok(vec![format!("This certificate is then also used for {}.", hosts.join(", "))])
}

fn describe_row(row: &certificates::Model) -> Value {
    match facts(&row.chain) {
        Ok(facts) => describe(&row.name, &row.chain, &facts),
        Err(_) => json!({ "name": row.name }),
    }
}

/// A certificate is public, so its mark tells people exactly which one it is.
fn describe(name: &str, chain: &str, facts: &Facts) -> Value {
    let mark: String =
        Sha256::digest(chain).iter().take(8).map(|byte| format!("{byte:02x}")).collect();
    json!({ "name": name, "domains": facts.names, "ends": facts.last_day, "mark": mark })
}

/// Where the sealed key belongs.
fn place(id: &str) -> String {
    format!("certificates.key:{id}")
}

#[cfg(test)]
mod tests;
