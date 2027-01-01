//! Certificates through the DNS account of a team.
//!
//! One for all names below a domain, such as `*.shop.com`, exists only for somebody who can change
//! the DNS of the domain. A single name gets its own another way, but that needs the ports 80 and
//! 443 open to the internet, which a server at home or in a VPN does not have. So a person chooses
//! that Podnest may use the team's DNS account for it, or brings a certificate. The changes here
//! only save the choice, and `engine` gets the certificate.

use std::collections::HashMap;

use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::domains,
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    ACTIVE, DnsAccount, LOOK, Wildcard, check, find, records, star_covers, star_of, target,
    tell_engine,
};
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{connections, outside_sites, services::Found, tunnel},
    instance_team, register_action,
};

/// The row in `settings` with the choice is this and the ID of the domain.
const CHOICE: &str = "domain_star:";
/// The same for what `engine` did. Its sealed half, with the private key, belongs to `engine` alone.
pub const STATE: &str = "domain_star_state:";

/// The account that a person chose, and the team it belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StarAccount {
    pub team_id: String,
    pub account: DnsAccount,
}

impl StarAccount {
    fn describe(&self) -> Value {
        json!({ "account": self.account.name, "zone": self.account.zone })
    }
}

/// What people chose, by the ID of the domain. Also of domains that are gone since.
pub async fn star_accounts(db: &impl ConnectionTrait) -> Result<HashMap<String, StarAccount>> {
    check::read_all(db, CHOICE).await
}

/// How far the certificates of these domains are, by ID.
pub async fn star_states(
    db: &impl ConnectionTrait,
    ids: impl IntoIterator<Item = &str>,
) -> Result<HashMap<String, Wildcard>> {
    check::read(db, STATE, ids).await
}

pub async fn forget_star(tx: &WriteTx, id: &str) -> Result<()> {
    check::remove(tx, CHOICE, id).await
}

async fn chosen(tx: &WriteTx, id: &str) -> Result<Option<StarAccount>> {
    Ok(check::read(&**tx, CHOICE, [id]).await?.remove(id))
}

/// Whether another team already uses a name that this star covers. Its visitors would get the
/// certificate of the star.
pub async fn below_of_others(db: &impl ConnectionTrait, star: &str, team_id: &str) -> Result<bool> {
    let Some(base) = star_of(star) else { return Ok(false) };
    let below = domains::Entity::find()
        .filter(domains::Column::Host.ends_with(format!(".{base}")))
        .filter(domains::Column::Status.eq(ACTIVE));
    for row in below.all(db).await? {
        if row.host != star
            && star_covers(star, &row.host)
            && Found::find(db, &row.service_id).await?.place.project.team_id != team_id
        {
            return Ok(true);
        }
    }
    // Those belong to the install.
    Ok(outside_sites::below(db, star).await? && instance_team(db).await? != team_id)
}

pub(super) fn in_the_way(star: &str) -> Error {
    let message = format!(
        "Another team on this Podnest uses a name that {star} would cover. Add the names that you \
         need one by one."
    );
    Error::invalid("host", message)
}

/// Lets Podnest get the certificate of `*.shop.com` or `shop.com` through the DNS account that holds
/// `shop.com`, and renew it.
#[derive(Serialize, Deserialize)]
pub struct GetCertificate {
    /// The ID of the domain.
    pub id: String,
}

register_action!(GetCertificate);

impl GetCertificate {
    async fn account(&self, tx: &WriteTx, row: &domains::Model) -> Result<StarAccount> {
        let base = star_of(&row.host).unwrap_or(&row.host);
        if row.certificate_id.is_some() {
            return Err(Error::conflict(format!("{} uses a certificate of your own.", row.host)));
        }
        if tunnel::describe(&**tx).await?["on"] == true {
            return Err(Error::conflict(
                "Visitors come through the Cloudflare Tunnel, which has its own certificate.",
            ));
        }
        if chosen(tx, &self.id).await?.is_some() {
            return Err(Error::conflict("Podnest already looks after this certificate."));
        }
        let team_id = Found::find_active(&**tx, &row.service_id).await?.place.project.team_id;
        let known = records(&**tx, [&*self.id]).await?.remove(&self.id).unwrap_or_default();
        // Just after the project changed its team, it can still be one of the old team.
        let account = known.account.filter(|_| known.team_id == team_id);
        let Some(account) = account else {
            return Err(Error::conflict(format!(
                "No DNS account of this team holds {base}. Connect the one that does, or add a \
                 certificate for {}.",
                row.host
            )));
        };
        Ok(StarAccount { team_id, account })
    }
}

#[async_trait]
impl Action for GetCertificate {
    const NAME: &'static str = "domains.get_certificate";
    const PERMISSION: &'static str = "domains.update";
    // It writes into the DNS of the team again and again.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    /// Whoever may only change one project may not write into a domain of the team.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let team = target(tx, &self.id).await?.team_id;
        let known = records(&**tx, [&*self.id]).await?.remove(&self.id).unwrap_or_default();
        let target = |account: DnsAccount| connections::target_of(&team, &account.connection_id);
        let account = known.account.map(|account| ("connections.read".to_owned(), target(account)));
        Ok(account.into_iter().collect())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(tx, &self.id).await?;
        let chosen = self.account(tx, &row).await?;
        let warnings = vec![format!(
            "Podnest adds a TXT record at _acme-challenge.{} for each new certificate, and removes \
             it after some minutes.",
            star_of(&row.host).unwrap_or(&row.host)
        )];
        Ok(Change { after: chosen.describe(), warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = find(tx, &self.id).await?;
        let found = Found::find_active(&**tx, &row.service_id).await?;
        let chosen = self.account(tx, &row).await?;
        check::write(tx, CHOICE, &self.id, &chosen).await?;
        tell_engine(cx, tx, LOOK, &found).await?;
        let undo = Undo::Run {
            action: StopCertificate::NAME,
            args: json!({ "id": self.id }),
            expects: chosen.describe(),
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Throws the certificate away that Podnest got through a DNS account, and gets no new one there.
#[derive(Serialize, Deserialize)]
pub struct StopCertificate {
    /// The ID of the domain.
    pub id: String,
}

register_action!(StopCertificate);

#[async_trait]
impl Action for StopCertificate {
    const NAME: &'static str = "domains.stop_certificate";
    const PERMISSION: &'static str = "domains.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(tx, &self.id).await?;
        let Some(chosen) = chosen(tx, &self.id).await? else {
            return Err(Error::conflict(format!(
                "Podnest does not look after a certificate for {}.",
                row.host
            )));
        };
        let warnings = match &row.certificate_id {
            None if star_of(&row.host).is_none() => vec![format!(
                "Podnest then gets one for {} another way. For that, the internet must reach this \
                 server on the ports 80 and 443.",
                row.host
            )],
            None => vec![format!("Browsers no longer open {} without another one.", row.host)],
            Some(_) => Vec::new(),
        };
        Ok(Change { before: chosen.describe(), warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = find(tx, &self.id).await?;
        let found = Found::find_active(&**tx, &row.service_id).await?;
        forget_star(tx, &self.id).await?;
        tell_engine(cx, tx, LOOK, &found).await?;
        let undo = Undo::Run {
            action: GetCertificate::NAME,
            args: json!({ "id": self.id }),
            expects: Value::Null,
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}
