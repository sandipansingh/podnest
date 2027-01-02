//! A preview that a person or a CI job asks for, without previews being switched on.

use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    kinds::{EnvironmentKind, SourceKind},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    BranchJob, BranchPush, UpdatePreview,
    actions::can_have,
    branches::{LONGEST_NAME, free_line, save_job},
};
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        deploys::with_tag,
        services::{Found, SourceSpec},
    },
    register_action,
};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// A CI job that is stopped never says that its pull request is closed.
const DAYS: u32 = 14;
const MOST_DAYS: u32 = 90;

/// Makes one preview of an app, or brings it up to date.
#[derive(Serialize, Deserialize)]
pub struct RequestPreview {
    service_id: String,
    what: What,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum What {
    Branch(String),
    Image { tag: String, number: u64, days: u32 },
}

impl RequestPreview {
    /// It follows each push like every other one, until the branch is deleted or somebody closes it.
    /// `engine` asks the host for the branch, so what goes wrong is said on the **Previews** tab.
    pub fn of_branch(service_id: impl Into<String>, branch: impl Into<String>) -> Self {
        Self { service_id: service_id.into(), what: What::Branch(branch.into()) }
    }

    /// The app's own image with another tag, for the pull request it was made from. The same again
    /// deploys it again. It is closed after so many days without that.
    pub fn of_image(
        service_id: impl Into<String>,
        tag: impl Into<String>,
        number: u64,
        days: Option<u32>,
    ) -> Self {
        let what = What::Image { tag: tag.into(), number, days: days.unwrap_or(DAYS) };
        Self { service_id: service_id.into(), what }
    }

    /// The change that does it, if it is about an image.
    async fn of_tag(&self, tx: &WriteTx, now: i64) -> Result<Option<UpdatePreview>> {
        let What::Image { tag, number, days } = &self.what else { return Ok(None) };
        if !(1..=MOST_DAYS).contains(days) {
            let message = format!("Choose a number from 1 to {MOST_DAYS}.");
            return Err(Error::invalid("days", message));
        }
        if *number == 0 {
            return Err(Error::invalid("pull_request", "Give the number of the pull request."));
        }
        let source = SourceSpec::find(&**tx, &self.service_id).await?;
        let source = source.ok_or_else(|| Error::conflict("The app has no source any more."))?;
        with_tag(&source, tag)?;
        let until = now + i64::from(*days) * DAY_MS;
        Ok(Some(UpdatePreview::of_image(&self.service_id, tag, *number, until)))
    }
}

register_action!(RequestPreview);

#[async_trait]
impl Action for RequestPreview {
    const NAME: &'static str = "previews.request";
    const PERMISSION: &'static str = "services.create";
    // It runs the code of the branch or image with the app's secrets.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    /// It deploys what the caller chooses, with the secrets of an app that is there already. And as for
    /// doing it by hand, another image of a private registry needs the right to its connection.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let mut needs = vec![("deploys.create".to_owned(), self.target(tx).await?)];
        if matches!(self.what, What::Image { .. }) {
            let found = Found::find_active(&**tx, &self.service_id).await?;
            if let Some(source) = SourceSpec::find(&**tx, &self.service_id).await? {
                needs.extend(source.needs(None, &found.place.project.team_id));
            }
        }
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let warnings = vec![
            "Its code gets the env vars and config files of the app, and its real database too, \
             unless previews have a copy."
                .to_owned(),
        ];
        let branch = match &self.what {
            What::Branch(branch) => branch.trim(),
            What::Image { .. } => {
                let Some(update) = self.of_tag(tx, 0).await? else { return Ok(Change::default()) };
                return Ok(Change { warnings, ..update.preview(tx).await? });
            }
        };
        let found = Found::find_active(&**tx, &self.service_id).await?;
        can_have(tx, &found.service).await?;
        if found.place.environment.kind == EnvironmentKind::Preview {
            return Err(Error::conflict("This is a preview itself."));
        }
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
        Ok(Change { after: json!({ "branch": branch }), warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let now = cx.clock.now_ms();
        let branch = match &self.what {
            What::Branch(branch) => branch.trim().to_owned(),
            What::Image { .. } => {
                let update = self.of_tag(tx, now).await?;
                return update.ok_or_else(|| Error::not_found("image"))?.apply(cx, tx).await;
            }
        };
        let found = Found::find_active(&**tx, &self.service_id).await?;
        let push = BranchPush { branch, asked: true, at: now, ..Default::default() };
        let service_id = self.service_id.clone();
        let job = BranchJob { service_id, pushes: vec![push], ..Default::default() };
        save_job(tx, &found.service.server_id, job, now).await?;
        let reason = "Remove the preview instead.".to_owned();
        Ok((Ref { id: self.service_id.clone() }, Undo::Impossible { reason }))
    }
}
