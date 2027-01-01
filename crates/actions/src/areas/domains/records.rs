//! The DNS records that Podnest makes for a domain, at a DNS provider that the team connected.
//!
//! The changes here only save what a person chose. `engine` asks the provider, and notes what it
//! found and made. It never touches a record that it did not make.

use std::collections::HashMap;

use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{WriteTx, entities::domains, sea_orm::ConnectionTrait};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{ACTIVE, Check, LOOK, check, checks, find, target, tell_engine};
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{connections, services::Found, tunnel},
    register_action,
};

/// Its row in `settings` is this and the ID of the domain. It outlives the domain, until the
/// records are gone too.
const KEY: &str = "domain_records:";

/// All records here are written like `A shop.com 203.0.113.7`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Records {
    /// Whose domain it is, also when the domain is gone.
    #[serde(default)]
    pub team_id: String,
    /// The account of the team that holds the domain.
    pub account: Option<DnsAccount>,
    /// What a person chose to have made.
    pub wanted: Vec<String>,
    /// A person chose to have those in `made` removed.
    pub remove: bool,
    /// What Podnest made, and what it may have made.
    pub made: Vec<MadeRecord>,
    /// Why the last try failed and what helps, for the person.
    pub problem: Option<String>,
    pub tries: u32,
    pub next_try_at: i64,
    /// When to ask the accounts of the team again which domains they hold.
    pub look_again_at: i64,
    /// Tells the accounts of the last look from new ones.
    pub known: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnsAccount {
    pub connection_id: String,
    /// The name that the team gave to the connection.
    pub name: String,
    pub zone_id: String,
    pub zone: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MadeRecord {
    pub record: String,
    pub account: DnsAccount,
    /// The provider said yes. It is saved before the provider is asked, so that none is forgotten,
    /// and without an answer nobody knows whose the record is that is there later.
    pub sure: bool,
}

impl Records {
    /// What an account of the team could make now, so that visitors find the domain.
    pub fn missing(&self, check: &Check) -> Vec<String> {
        let is_made = |record: &String| self.sure().any(|made| made.record == *record);
        let leads = (!check.leads_here).then_some(&check.record);
        let all = leads.into_iter().chain([&check.proof]).flatten();
        all.filter(|record| !is_made(record)).cloned().collect()
    }

    /// What Podnest made for certain.
    pub fn sure(&self) -> impl Iterator<Item = &MadeRecord> {
        self.made.iter().filter(|made| made.sure)
    }

    /// Those that are there or will be.
    fn own(&self) -> Vec<&str> {
        if self.remove {
            return Vec::new();
        }
        let new = self.wanted.iter().filter(|new| self.sure().all(|old| old.record != **new));
        self.sure().map(|made| &*made.record).chain(new.map(|new| &**new)).collect()
    }

    /// The accounts that hold these records. Whoever may only change one project may not write
    /// into a domain of the team.
    fn needs(&self, team_id: &str, offered: bool) -> Vec<(String, Target)> {
        let offered = self.account.iter().filter(|_| offered || !self.wanted.is_empty());
        let mut ids: Vec<_> = offered
            .chain(self.made.iter().map(|made| &made.account))
            .map(|account| &*account.connection_id)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids.into_iter()
            .map(|id| ("connections.read".to_owned(), connections::target_of(team_id, id)))
            .collect()
    }

    fn describe(&self) -> Value {
        json!({ "records": self.own() })
    }
}

/// What is known about the records of these domains, by ID.
pub async fn records(
    db: &impl ConnectionTrait,
    ids: impl IntoIterator<Item = &str>,
) -> Result<HashMap<String, Records>> {
    check::read(db, KEY, ids).await
}

/// Of all domains, also of those that are deleted and still have some.
pub async fn all_records(db: &impl ConnectionTrait) -> Result<HashMap<String, Records>> {
    check::read_all(db, KEY).await
}

pub async fn save_records(tx: &WriteTx, id: &str, records: &Records) -> Result<()> {
    check::write(tx, KEY, id, records).await
}

pub async fn forget_records(tx: &WriteTx, id: &str) -> Result<()> {
    check::remove(tx, KEY, id).await
}

async fn of(tx: &WriteTx, id: &str) -> Result<Records> {
    Ok(records(&**tx, [id]).await?.remove(id).unwrap_or_default())
}

/// For whoever deletes the domain.
pub(super) async fn warning(tx: &WriteTx, id: &str) -> Result<Option<String>> {
    let records = of(tx, id).await?;
    let own = records.own();
    let Some(account) = records.sure().next().map(|made| &made.account) else { return Ok(None) };
    Ok(Some(format!(
        "Podnest also removes what it made at {}: {}.",
        account.name,
        own.join(" and ")
    )))
}

/// Makes the missing DNS records of a domain through a DNS account that the team connected.
#[derive(Serialize, Deserialize)]
pub struct CreateRecords {
    /// The ID of the domain.
    pub id: String,
}

register_action!(CreateRecords);

impl CreateRecords {
    /// What to make, and what is known so far.
    async fn wanted(
        &self,
        tx: &WriteTx,
        row: &domains::Model,
    ) -> Result<(Vec<String>, DnsAccount, Records)> {
        if tunnel::describe(&**tx).await?["on"] == true {
            return Err(Error::conflict(
                "Visitors come through the Cloudflare Tunnel, so this record would lead nowhere.",
            ));
        }
        let records = of(tx, &self.id).await?;
        let check = checks(&**tx, [&*self.id]).await?.remove(&self.id).unwrap_or_default();
        let missing = records.missing(&check);
        if missing.is_empty() {
            return Err(Error::conflict(format!("No DNS record is missing for {}.", row.host)));
        }
        let Some(account) = records.account.clone() else {
            return Err(Error::conflict(format!(
                "No DNS account of this team holds {}. Connect the one that does, or add the \
                 record there yourself.",
                row.host
            )));
        };
        Ok((missing, account, records))
    }
}

#[async_trait]
impl Action for CreateRecords {
    const NAME: &'static str = "domains.create_records";
    const PERMISSION: &'static str = "domains.update";
    // It changes something outside of Podnest, and leads visitors here.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let team = target(tx, &self.id).await?.team_id;
        Ok(of(tx, &self.id).await?.needs(&team, true))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(tx, &self.id).await?;
        let (wanted, account, _) = self.wanted(tx, &row).await?;
        Ok(Change {
            after: json!({ "records": wanted, "account": account.name, "zone": account.zone }),
            ..Default::default()
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = find(tx, &self.id).await?;
        let found = Found::find_active(&**tx, &row.service_id).await?;
        let (wanted, _, records) = self.wanted(tx, &row).await?;
        let records =
            Records { wanted, remove: false, problem: None, tries: 0, next_try_at: 0, ..records };
        save_records(tx, &self.id, &records).await?;
        tell_engine(cx, tx, LOOK, &found).await?;
        let undo = Undo::Run {
            action: RemoveRecords::NAME,
            args: json!({ "id": self.id }),
            expects: records.describe(),
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Removes the DNS records that Podnest made for a domain, and no others.
#[derive(Serialize, Deserialize)]
pub struct RemoveRecords {
    /// The ID of the domain.
    pub id: String,
}

register_action!(RemoveRecords);

#[async_trait]
impl Action for RemoveRecords {
    const NAME: &'static str = "domains.remove_records";
    const PERMISSION: &'static str = "domains.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let team = target(tx, &self.id).await?.team_id;
        Ok(of(tx, &self.id).await?.needs(&team, false))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(tx, &self.id).await?;
        let records = of(tx, &self.id).await?;
        if records.own().is_empty() {
            return Err(Error::conflict(format!("Podnest made no DNS record for {}.", row.host)));
        }
        let warnings = (row.status == ACTIVE)
            .then(|| format!("Visitors no longer find {} without another record.", row.host));
        Ok(Change {
            before: records.describe(),
            warnings: warnings.into_iter().collect(),
            ..Default::default()
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = find(tx, &self.id).await?;
        let found = Found::find_active(&**tx, &row.service_id).await?;
        let records = Records {
            wanted: Vec::new(),
            remove: true,
            problem: None,
            tries: 0,
            next_try_at: 0,
            ..of(tx, &self.id).await?
        };
        save_records(tx, &self.id, &records).await?;
        tell_engine(cx, tx, LOOK, &found).await?;
        let reason = "The page of the domain can create the record again.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// Tells people that records stay at their DNS account although the domain is gone. Only `engine`
/// does this, after it tried for hours.
#[derive(Serialize, Deserialize)]
pub struct RecordsLeft {
    pub team_id: String,
    /// The ID that the domain had.
    pub id: String,
    /// Each with the account that holds it.
    pub records: Vec<String>,
}

register_action!(RecordsLeft);

#[async_trait]
impl Action for RecordsLeft {
    const NAME: &'static str = "domains.records_left";
    const PERMISSION: &'static str = "domains.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, _: &WriteTx) -> Result<Target> {
        Ok(Target {
            team_id: self.team_id.clone(),
            project_id: None,
            environment_id: None,
            kind: "domain",
            id: Some(self.id.clone()),
        })
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        if of(tx, &self.id).await?.made.is_empty() {
            return Err(Error::conflict("Podnest has no record there any more."));
        }
        Ok(Change {
            before: json!({ "records": self.records }),
            warnings: vec!["Podnest could not remove these. Remove them at the provider.".into()],
            ..Default::default()
        })
    }

    async fn apply(&self, _: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        forget_records(tx, &self.id).await?;
        let reason = "The domain is gone.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}
