use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::jobs,
    kinds::{JobKind, JobState},
    queue::{self, NewJob},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{Action, Change, Cx, LOCAL_SERVER, Ref, Risk, Target, Undo, register_action};

/// Updates Podnest to the newest version. Only for people of the first team, because every team
/// uses the same install.
#[derive(Default, Serialize, Deserialize)]
pub struct UpdatePodnest {
    /// Nobody asked for it. The server then leaves out a version that did not start before.
    #[serde(default)]
    pub automatic: bool,
}

impl UpdatePodnest {
    /// What `payload.handler` of the job says.
    pub const HANDLER: &'static str = "system.update";
}

register_action!(UpdatePodnest);

#[async_trait]
impl Action for UpdatePodnest {
    const NAME: &'static str = "system.update";
    const PERMISSION: &'static str = "system.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        super::target(&**tx).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let going_on = jobs::Entity::find()
            .filter(jobs::Column::GroupKey.eq(Self::HANDLER))
            .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
            .one(&**tx)
            .await?;
        if going_on.is_some() {
            return Err(Error::conflict("An update is already waiting to start."));
        }
        let pause = "The dashboard is away for about a minute. Hosted sites keep running.";
        Ok(Change {
            before: json!({ "version": env!("CARGO_PKG_VERSION") }),
            after: json!({ "version": "latest" }),
            warnings: vec![pause.to_owned()],
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let job = NewJob {
            kind: JobKind::Update,
            payload: json!({
                "handler": Self::HANDLER,
                "version": "latest",
                "automatic": self.automatic,
            }),
            server_id: LOCAL_SERVER.to_owned(),
            group_key: Some(Self::HANDLER.to_owned()),
            run_at_ms: cx.clock.now_ms(),
        };
        let id = queue::enqueue(tx, job).await?;
        let reason = "To go back a version, run \"podnest-admin back\" on the server.";
        Ok((Ref { id }, Undo::Impossible { reason: reason.to_owned() }))
    }
}
