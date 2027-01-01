use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::domains,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, IntoActiveModel},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{ACTIVE, find, target, tell_engine};
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{base_domains, gate::APPLY, services::Found},
    register_action,
};

/// Switches a domain off or on again. It keeps its name, its proof, its settings and its
/// certificate. Visitors see a page that says so.
#[derive(Serialize, Deserialize)]
pub struct SwitchDomain {
    pub id: String,
    pub is_off: bool,
}

register_action!(SwitchDomain);

fn describe(row: &domains::Model, is_off: bool) -> Value {
    json!({ "host": row.host, "is_off": is_off })
}

#[async_trait]
impl Action for SwitchDomain {
    const NAME: &'static str = "domains.switch";
    const PERMISSION: &'static str = "domains.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(tx, &self.id).await?;
        if row.is_off == self.is_off {
            let now = if self.is_off { "off" } else { "on" };
            return Err(Error::conflict(format!("{} is switched {now} already.", row.host)));
        }
        let warns = self.is_off && row.status == ACTIVE;
        let warnings = warns.then(|| format!("Visitors of {} no longer reach the app.", row.host));
        let mut warnings: Vec<_> = warnings.into_iter().collect();
        if self.is_off {
            warnings.extend(base_domains::warning(&**tx, &row).await?);
        }
        Ok(Change {
            before: describe(&row, row.is_off),
            after: describe(&row, self.is_off),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = find(tx, &self.id).await?;
        let found = Found::find_active(&**tx, &row.service_id).await?;
        let expects = describe(&row, self.is_off);
        let args = json!({ "id": self.id, "is_off": !self.is_off });
        let mut row = row.into_active_model();
        row.is_off = Set(self.is_off);
        row.update(&**tx).await?;
        tell_engine(cx, tx, APPLY, &found).await?;
        Ok((Ref { id: self.id.clone() }, Undo::Run { action: Self::NAME, args, expects }))
    }
}
