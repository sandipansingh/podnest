//! Looking after the install itself: updates, and letting somebody who is locked out back in.

mod copy;
mod domains;
mod recover;
mod update;

use podnest_core::Result;
use podnest_db::sea_orm::ConnectionTrait;

use crate::{Target, instance_team};

pub use copy::DatabaseCopied;
pub use domains::{
    ChangeOwnDomains, OwnDomains, SignEverybodyOut, dashboard_names, remember_dashboard,
};
pub use recover::{ChangeEmail, ResetPassword, ResetTwoFactor};
pub use update::UpdatePodnest;

/// The install as a whole. It belongs to the first team, so other teams' Owners cannot change it.
pub async fn target(db: &impl ConnectionTrait) -> Result<Target> {
    Ok(Target {
        team_id: instance_team(db).await?,
        project_id: None,
        environment_id: None,
        kind: "page",
        id: None,
    })
}
