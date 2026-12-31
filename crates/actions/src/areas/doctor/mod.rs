//! What Podnest can fix by itself when `GET /system/doctor` finds a problem.
//!
//! A fix must never lose anything. None of them touches a volume of an app, a database, the
//! firewall, or something that Podnest did not make.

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

use crate::{
    Action, Change, Cx, LOCAL_SERVER, Ref, Risk, Target, Undo, areas::system, register_action,
};

/// The problems with a fix. Each has the name of its finding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fix {
    /// The disk is almost full.
    DiskSpace,
    /// Caddy is stopped or does not have its settings.
    Caddy,
    /// Apps that nobody can reach, because their environment's network is gone.
    Networks,
}

impl Fix {
    pub const ALL: [Self; 3] = [Self::DiskSpace, Self::Caddy, Self::Networks];

    pub fn find(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|fix| fix.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::DiskSpace => "disk_space",
            Self::Caddy => "caddy",
            Self::Networks => "networks",
        }
    }

    /// Everything the fix does, for the person who decides about it.
    pub fn says(self) -> &'static str {
        match self {
            Self::DiskSpace => {
                "Podnest can delete its build cache and the images of deploys that failed. Every \
                 version you can go back to stays. The next build of each app takes longer."
            }
            Self::Caddy => {
                "Podnest can start Caddy if it is stopped, and give it all addresses again."
            }
            Self::Networks => {
                "Podnest can make the missing networks again and connect Caddy and the apps to \
                 them. The apps are not restarted."
            }
        }
    }
}

/// Fixes one problem. Only for people of the first team, because every team uses the same install.
#[derive(Serialize, Deserialize)]
pub struct FixProblem {
    /// The name of the finding.
    pub name: String,
}

impl FixProblem {
    /// What `payload.handler` of the job says, and the group of all these jobs. The payload has the
    /// `name` too.
    pub const HANDLER: &'static str = "system.fix";

    fn fix(&self) -> Result<Fix> {
        Fix::find(&self.name).ok_or_else(|| Error::not_found("fix"))
    }
}

register_action!(FixProblem);

#[async_trait]
impl Action for FixProblem {
    const NAME: &'static str = "system.fix";
    const PERMISSION: &'static str = "system.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        system::target(&**tx).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let fix = self.fix()?;
        let going_on = jobs::Entity::find()
            .filter(jobs::Column::GroupKey.eq(Self::HANDLER))
            .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
            .all(&**tx)
            .await?;
        if going_on.iter().any(|job| job.payload.0["name"] == fix.name()) {
            return Err(Error::conflict("Podnest is already fixing this."));
        }
        Ok(Change {
            before: json!({ "problem": fix.name() }),
            after: json!({ "fix": fix.says() }),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let job = NewJob {
            kind: JobKind::Update,
            payload: json!({ "handler": Self::HANDLER, "name": self.fix()?.name() }),
            server_id: LOCAL_SERVER.to_owned(),
            group_key: Some(Self::HANDLER.to_owned()),
            run_at_ms: cx.clock.now_ms(),
        };
        let id = queue::enqueue(tx, job).await?;
        let reason = "A fix only brings back what Podnest needs, or deletes what nobody needs.";
        Ok((Ref { id }, Undo::Impossible { reason: reason.to_owned() }))
    }
}
