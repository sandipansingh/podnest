//! A domain that is used although the public DNS does not lead here.
//!
//! Some names exist only in the DNS of a home or a company, and Podnest asks the DNS that everybody
//! sees. Only an Owner of the first team can say that such a name is right, because nothing here
//! shows that it is. With several teams, the name still has to be proven with its TXT record.

use std::collections::HashSet;

use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::domains,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, ConnectionTrait, IntoActiveModel},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{ACTIVE, LOOK, WAITING, check, checks, find, proof_name, target, tell_engine};
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{domains::needs_proof, gate::APPLY, services::Found, system},
    register_action,
};

/// The row in `settings` is this and the ID of the domain. It says whether the domain was live before,
/// because one that was stays so when the check comes back.
const KEY: &str = "domain_anyway:";

/// The IDs of the domains that are used anyway.
pub async fn used_anyway(db: &impl ConnectionTrait) -> Result<HashSet<String>> {
    Ok(check::read_all::<bool>(db, KEY).await?.into_keys().collect())
}

pub(super) async fn forget_anyway(tx: &WriteTx, id: &str) -> Result<()> {
    check::remove(tx, KEY, id).await
}

/// Whether the domain was live before, if it is used anyway.
async fn was_live(tx: &WriteTx, id: &str) -> Result<Option<bool>> {
    Ok(check::read::<bool>(&**tx, KEY, [id]).await?.remove(id))
}

/// Whether a domain that goes back to the check has to wait for its DNS.
async fn has_to_wait(tx: &WriteTx, row: &domains::Model) -> Result<bool> {
    if row.status != ACTIVE || was_live(tx, &row.id).await? == Some(true) {
        return Ok(false);
    }
    let check = checks(&**tx, [&*row.id]).await?.remove(&row.id).unwrap_or_default();
    Ok(!check.leads_here)
}

/// Lets visitors in at a domain without waiting until its DNS leads here.
#[derive(Serialize, Deserialize)]
pub struct UseAnyway {
    /// The ID of the domain.
    pub id: String,
}

register_action!(UseAnyway);

#[async_trait]
impl Action for UseAnyway {
    const NAME: &'static str = "domains.use_anyway";
    const PERMISSION: &'static str = "domains.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    /// It switches a check of the whole install off for this name.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Ok(vec![("*".to_owned(), system::target(&**tx).await?)])
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(tx, &self.id).await?;
        let host = &row.host;
        if was_live(tx, &self.id).await?.is_some() {
            return Err(Error::conflict(format!("{host} is already used without the DNS check.")));
        }
        let check = checks(&**tx, [&*self.id]).await?.remove(&self.id).unwrap_or_default();
        if row.status == ACTIVE && check.leads_here {
            return Err(Error::conflict(format!("{host} already leads here.")));
        }
        let mut warnings = vec![
            format!(
                "Podnest no longer checks whether the DNS of {host} leads here, and does not tell \
                 you if it stops. Only people whose own DNS leads here reach the app."
            ),
            format!(
                "Let's Encrypt usually cannot reach {host} then. It needs a certificate through a \
                 DNS account, or one of your own."
            ),
        ];
        if needs_proof(&**tx).await? && row.status == WAITING {
            warnings.push(format!(
                "Other teams use this Podnest too, so {host} still needs the TXT record of its \
                 team at {} in the public DNS.",
                proof_name(host)
            ));
        }
        Ok(Change { after: json!({ "used_anyway": true }), warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = find(tx, &self.id).await?;
        let found = Found::find_active(&**tx, &row.service_id).await?;
        check::write(tx, KEY, &self.id, &(row.status == ACTIVE)).await?;
        tell_engine(cx, tx, LOOK, &found).await?;
        let undo = Undo::Run {
            action: CheckAgain::NAME,
            args: json!({ "id": self.id }),
            expects: json!({ "used_anyway": true }),
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Goes back to the check. A domain whose DNS does not lead here waits again, and its visitors get
/// nothing, unless it was live before.
#[derive(Serialize, Deserialize)]
pub struct CheckAgain {
    /// The ID of the domain.
    pub id: String,
}

register_action!(CheckAgain);

#[async_trait]
impl Action for CheckAgain {
    const NAME: &'static str = "domains.check_again";
    const PERMISSION: &'static str = "domains.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(tx, &self.id).await?;
        if was_live(tx, &self.id).await?.is_none() {
            return Err(Error::conflict(format!(
                "Podnest already checks the DNS of {}.",
                row.host
            )));
        }
        let warnings = if has_to_wait(tx, &row).await? {
            vec![format!(
                "Visitors of {} no longer reach the app until its public DNS leads here.",
                row.host
            )]
        } else {
            Vec::new()
        };
        let before = json!({ "used_anyway": true });
        Ok(Change { before, warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = find(tx, &self.id).await?;
        let found = Found::find_active(&**tx, &row.service_id).await?;
        let waits = has_to_wait(tx, &row).await?;
        forget_anyway(tx, &self.id).await?;
        if waits {
            let mut row = row.into_active_model();
            row.status = Set(WAITING.to_owned());
            row.update(&**tx).await?;
            super::forget(tx, &self.id).await?;
            tell_engine(cx, tx, APPLY, &found).await?;
        }
        tell_engine(cx, tx, LOOK, &found).await?;
        let undo = Undo::Run {
            action: UseAnyway::NAME,
            args: json!({ "id": self.id }),
            expects: Value::Null,
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}
