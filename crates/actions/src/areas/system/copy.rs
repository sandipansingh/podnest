use async_trait::async_trait;
use podnest_core::Result;
use podnest_db::WriteTx;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{Action, Change, Cx, Risk, Target, Undo, register_action};

/// Records in the new database that everything was copied into it. The copy itself has to come
/// first, since this needs the teams and the older audit records.
#[derive(Serialize, Deserialize)]
pub struct DatabaseCopied {
    pub rows: u64,
}

register_action!(DatabaseCopied);

#[async_trait]
impl Action for DatabaseCopied {
    const NAME: &'static str = "system.copy_database";
    const PERMISSION: &'static str = "system.recover";
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        super::target(&**tx).await
    }

    async fn preview(&self, _tx: &WriteTx) -> Result<Change> {
        Ok(Change {
            before: json!({ "database": "sqlite" }),
            after: json!({ "database": "postgresql", "rows": self.rows }),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, _cx: &Cx, _tx: &WriteTx) -> Result<((), Undo)> {
        let reason = "The old database was kept as it was, so there is nothing to undo.";
        Ok(((), Undo::Impossible { reason: reason.to_owned() }))
    }
}
