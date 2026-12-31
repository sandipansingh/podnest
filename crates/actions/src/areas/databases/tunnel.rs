//! Access to a database from a person's own computer.

use podnest_db::{entities::audit_events, sea_orm::QueryOrder};

use super::*;
use crate::Actor;

/// A program on the other side opens many connections, and each has a tunnel of its own. One
/// record for all of them within this time says enough.
const RECORD_EVERY_MS: i64 = 60 * 60 * 1000;

/// Writes down that somebody got access. It changes nothing.
#[derive(Serialize, Deserialize)]
pub struct OpenTunnel {
    pub id: String,
}

register_action!(OpenTunnel);

#[async_trait]
impl Action for OpenTunnel {
    const NAME: &'static str = "databases.tunnel";
    const PERMISSION: &'static str = "databases.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find_active(&**tx, &self.id).await?.target())
    }

    async fn preview(&self, _tx: &WriteTx) -> Result<Change> {
        Ok(Change::default())
    }

    async fn apply(&self, _cx: &Cx, _tx: &WriteTx) -> Result<(Ref, Undo)> {
        let reason = "Opening a connection changes nothing.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

impl OpenTunnel {
    /// Whether this person or key already has a record that is new enough.
    pub async fn is_recorded(&self, cx: &Cx, actor: &Actor) -> Result<bool> {
        let last = audit_events::Entity::find()
            .filter(audit_events::Column::Action.eq(Self::NAME))
            .filter(audit_events::Column::TargetId.eq(&self.id))
            .filter(audit_events::Column::ActorId.eq(&actor.id))
            .order_by_desc(audit_events::Column::Sequence)
            .one(cx.db.read())
            .await?;
        Ok(last.is_some_and(|last| last.at > cx.clock.now_ms() - RECORD_EVERY_MS))
    }
}
