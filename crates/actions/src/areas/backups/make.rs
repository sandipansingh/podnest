//! Making one backup now, and deleting one.

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    kinds::{BackupReason, BackupState},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    NewBackup, Thing, enqueue_as, find_backup, is_named, open_jobs, remove_later, store_of_team,
    target_of,
};
use crate::{Action, Change, Cx, Ref, Risk, Target, Undo, register_action};

/// Backs up a service or Podnest itself now. It is kept until somebody deletes it.
#[derive(Serialize, Deserialize)]
pub struct CreateBackup {
    id: String,
    pub service_id: String,
    /// Only this database inside a project. Then the project stays online.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    pub store_id: String,
    #[serde(default)]
    offline: bool,
}

impl CreateBackup {
    pub fn new(service_id: impl Into<String>, store_id: impl Into<String>) -> Self {
        let (service_id, store_id) = (service_id.into(), store_id.into());
        Self { id: new_id("bak"), service_id, part: None, store_id, offline: false }
    }

    /// Only this database inside a project, by its name in the Compose file.
    pub fn only(self, part: Option<String>) -> Self {
        Self { part, ..self }
    }

    async fn thing(&self, tx: &WriteTx) -> Result<Thing> {
        Thing::find(&**tx, &self.service_id, self.part.as_deref()).await
    }

    /// What `goes_offline` says about the service. A wrong answer is refused.
    pub fn offline(self, offline: bool) -> Self {
        Self { offline, ..self }
    }
}

register_action!(CreateBackup);

#[async_trait]
impl Action for CreateBackup {
    const NAME: &'static str = "backups.create";
    const PERMISSION: &'static str = "backups.create";
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    fn risk(&self) -> Risk {
        if self.offline { Risk::Risky } else { Self::RISK }
    }

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(self.thing(tx).await?.target("backup", &self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Ok(self.thing(tx).await?.needs_to_stop())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let thing = self.thing(tx).await?;
        thing.check_ready(&**tx).await?;
        thing.check_told(self.offline)?;
        let store = store_of_team(&**tx, &self.store_id, thing.team_id()).await?;
        let after = json!({ "of": thing.name(), "saved_in": store.name });
        Ok(Change { after, warnings: thing.warnings(&store), ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        self.thing(tx).await?.check_part(cx, tx).await?;
        let new = NewBackup {
            service_id: self.service_id.clone(),
            part: self.part.clone(),
            store_id: self.store_id.clone(),
            plan_id: None,
            reason: BackupReason::Manual,
            expires_at: None,
        };
        enqueue_as(cx, tx, &self.id, new).await?;
        let reason = "A backup changes nothing. Delete it if you do not need it.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// Deletes a backup for good, also the last one of a service.
#[derive(Serialize, Deserialize)]
pub struct DeleteBackup {
    pub id: String,
}

register_action!(DeleteBackup);

#[async_trait]
impl Action for DeleteBackup {
    const NAME: &'static str = "backups.delete";
    const PERMISSION: &'static str = "backups.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target_of(&**tx, &find_backup(tx, &self.id).await?).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let backup = find_backup(tx, &self.id).await?;
        if is_named(&open_jobs(&**tx).await?, &self.id) {
            return Err(Error::conflict("This backup is being used. Try again when that is done."));
        }
        let before = json!({ "state": backup.state, "size_bytes": backup.size_bytes });
        let good = backup.state == BackupState::Done;
        let warnings = good.then(|| "It cannot be brought back.".to_owned()).into_iter().collect();
        Ok(Change { before, after: Value::Null, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        remove_later(cx, tx, &self.id).await?;
        let reason = "A deleted backup is gone for good.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}
