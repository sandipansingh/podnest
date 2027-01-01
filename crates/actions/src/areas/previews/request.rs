//! A preview that a person asks for, without a pull request and without previews being switched on.

use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    kinds::{EnvironmentKind, SourceKind},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    BranchJob, BranchPush,
    actions::can_have,
    branches::{LONGEST_NAME, free_line, save_job},
};
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::services::{Found, SourceSpec},
    register_action,
};

/// Makes a preview of one branch of the app's repository. It follows each push like every other one,
/// until the branch is deleted or somebody closes it. `engine` asks the host for the branch, so what
/// goes wrong is said on the **Previews** tab.
#[derive(Serialize, Deserialize)]
pub struct RequestPreview {
    pub service_id: String,
    pub branch: String,
}

register_action!(RequestPreview);

#[async_trait]
impl Action for RequestPreview {
    const NAME: &'static str = "previews.request";
    const PERMISSION: &'static str = "services.create";
    // It runs the code of the branch with the app's secrets.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    /// It deploys what the caller chooses, with the secrets of an app that is there already.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Ok(vec![("deploys.create".to_owned(), self.target(tx).await?)])
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        can_have(tx, &found.service).await?;
        if found.place.environment.kind == EnvironmentKind::Preview {
            return Err(Error::conflict("This is a preview itself."));
        }
        let branch = self.branch.trim();
        // The others mean something else in the source of an app: the code of a fork, or a tag.
        if branch.is_empty()
            || branch.len() > LONGEST_NAME
            || branch.starts_with("refs/")
            || branch.chars().any(char::is_control)
        {
            return Err(Error::invalid("branch", "Enter the name of a branch."));
        }
        let source = SourceSpec::find(&**tx, &self.service_id).await?;
        let source = source.filter(|it| matches!(it.kind, SourceKind::Git | SourceKind::Github));
        let source = source.ok_or_else(|| {
            Error::conflict("Only what comes from a Git repository can have a preview of a branch.")
        })?;
        if source.tag_pattern.is_none() && source.branch.as_deref() == Some(branch) {
            return Err(Error::invalid("branch", "This is the branch of the app itself."));
        }
        free_line(tx, &self.service_id, branch).await?;
        let warnings = vec![
            "The code of this branch gets the env vars and config files of the app, and its real \
             database too, unless previews have a copy."
                .to_owned(),
        ];
        Ok(Change { after: json!({ "branch": branch }), warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        let now = cx.clock.now_ms();
        let push = BranchPush {
            branch: self.branch.trim().to_owned(),
            asked: true,
            at: now,
            ..Default::default()
        };
        let service_id = self.service_id.clone();
        let job = BranchJob { service_id, pushes: vec![push], ..Default::default() };
        save_job(tx, &found.service.server_id, job, now).await?;
        let reason = "Remove the preview instead.".to_owned();
        Ok((Ref { id: self.service_id.clone() }, Undo::Impossible { reason }))
    }
}
