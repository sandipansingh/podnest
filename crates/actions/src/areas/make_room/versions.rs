//! Which earlier versions may go. Everything that deletes one asks here, in the same transaction
//! that saves that it is gone. A person who goes back at that moment either comes first, and then
//! the version is needed, or is told that it is not on the server any more.

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::{deploys, jobs, services},
    kinds::{DeployState, JobState, ServiceKind, SourceKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, QueryFilter, QueryOrder, QuerySelect, Select,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Action, Change, Cx, Risk, Target, Undo,
    areas::{
        backups::is_going_back,
        compose::StackSettings,
        moves::is_moving,
        services::{Found, SourceSpec},
        templates::TemplateSettings,
    },
    register_action,
};

fn is_stack(service: &services::Model) -> bool {
    matches!(service.kind, ServiceKind::Compose | ServiceKind::Template)
}

/// What decides about a version, without its env vars and files: an app can have thousands, and those
/// of a project can have megabytes each.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub id: String,
    pub number: i64,
    pub live_at: Option<i64>,
}

/// The versions whose images are on a server, as far as the database knows.
fn with_images(service: &services::Model) -> Select<deploys::Entity> {
    let has_images = if is_stack(service) {
        // Quotes inside of a value have a backslash in JSON, so this is only found where it is a
        // field, and one without images does not have the field.
        deploys::Column::Settings.contains(r#""images":{""#)
    } else {
        deploys::Column::Image.is_not_null()
    };
    deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(&service.id))
        .filter(deploys::Column::State.eq(DeployState::Ready))
        .filter(has_images)
}

/// The versions besides the live one that are still on the server, the newest first.
pub async fn earlier(db: &impl ConnectionTrait, service: &services::Model) -> Result<Vec<Version>> {
    let found: Vec<(String, i64, Option<i64>)> = with_images(service)
        .select_only()
        .columns([deploys::Column::Id, deploys::Column::Number, deploys::Column::LiveAt])
        .order_by_desc(deploys::Column::Number)
        .into_tuple()
        .all(db)
        .await?;
    let found = found.into_iter().map(|(id, number, live_at)| Version { id, number, live_at });
    Ok(found.filter(|row| service.live_deploy_id.as_ref() != Some(&row.id)).collect())
}

/// The whole rows of versions that `spare` gave free, the oldest first.
pub async fn whole(db: &impl ConnectionTrait, versions: &[Version]) -> Result<Vec<deploys::Model>> {
    let mut rows = Vec::new();
    for version in versions {
        rows.extend(deploys::Entity::find_by_id(&version.id).one(db).await?);
    }
    Ok(rows)
}

/// What the open jobs are about.
struct InJobs(Vec<String>);

impl InJobs {
    fn name(&self, version: &str) -> bool {
        self.0.iter().any(|text| text.contains(version))
    }
}

/// The open jobs, to ask whether one names a version: going back to it, waking it, or taking a copy of it.
/// `asleep` is one whose own job for going to sleep asks this.
async fn open_jobs(db: &impl ConnectionTrait, asleep: Option<&str>) -> Result<InJobs> {
    let open = jobs::Entity::find()
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
        .all(db)
        .await?;
    let texts: Vec<String> = open
        .into_iter()
        .filter(|job| {
            let payload = &job.payload.0;
            !(job.state == JobState::Running
                && payload["handler"] == "sleep"
                && asleep.is_some_and(|id| payload["deploy_id"] == *id))
        })
        .map(|job| job.payload.0.to_string())
        .collect();
    Ok(InJobs(texts))
}

/// Whether the versions of a service must stay as they are for now.
async fn is_changing(db: &impl ConnectionTrait, service: &services::Model) -> Result<bool> {
    let updating =
        service.kind == ServiceKind::Template && TemplateSettings::of(service)?.update.is_some();
    Ok(updating || is_moving(db, &service.id).await? || is_going_back(db, &service.id).await?)
}

/// The earlier versions that nobody needs, the oldest first, if the newest `most` of them stay.
///
/// Never the one that was live before, never the newest one, which can wait to go live, and none
/// that a job works with. An app that sleeps or is stopped still has its live version.
pub async fn spare(
    db: &impl ConnectionTrait,
    service: &services::Model,
    most: usize,
    asleep: Option<&str>,
) -> Result<Vec<Version>> {
    let earlier = earlier(db, service).await?;
    let most = most.max(1);
    if earlier.len() <= most || is_changing(db, service).await? {
        return Ok(Vec::new());
    }
    let before = earlier
        .iter()
        .filter(|row| row.live_at.is_some())
        .max_by_key(|row| (row.live_at, row.number))
        .map(|row| row.id.clone());
    let in_jobs = open_jobs(db, asleep).await?;
    let mut spare: Vec<_> = earlier
        .into_iter()
        .skip(most)
        .filter(|row| before.as_ref() != Some(&row.id) && !in_jobs.name(&row.id))
        .collect();
    spare.reverse();
    Ok(spare)
}

/// Which of these deploys nobody needs, though their images are still on a server: failed and
/// canceled ones, and versions that were given up before and could not be deleted then.
///
/// One that the database does not know is not in the answer.
pub async fn left_over(
    db: &impl ConnectionTrait,
    service: &services::Model,
    ids: &[String],
) -> Result<Vec<String>> {
    if ids.is_empty() || is_changing(db, service).await? {
        return Ok(Vec::new());
    }
    let ids = || deploys::Column::Id.is_in(ids);
    let over = [DeployState::Failed, DeployState::Canceled, DeployState::Ready];
    let over: Vec<String> = deploys::Entity::find()
        .select_only()
        .column(deploys::Column::Id)
        .filter(deploys::Column::ServiceId.eq(&service.id))
        .filter(deploys::Column::State.is_in(over))
        .filter(ids())
        .into_tuple()
        .all(db)
        .await?;
    let kept: Vec<String> = with_images(service)
        .select_only()
        .column(deploys::Column::Id)
        .filter(ids())
        .into_tuple()
        .all(db)
        .await?;
    let in_jobs = open_jobs(db, None).await?;
    let needed = |id: &String| {
        service.live_deploy_id.as_ref() == Some(id) || kept.contains(id) || in_jobs.name(id)
    };
    Ok(over.into_iter().filter(|id| !needed(id)).collect())
}

/// Saves that versions are not on the server any more. `engine` deletes them after the commit.
pub async fn remove(
    tx: &WriteTx,
    service: &services::Model,
    rows: &[deploys::Model],
) -> Result<()> {
    for row in rows {
        let mut change = row.clone().into_active_model();
        if is_stack(service) {
            let mut settings = StackSettings::read(&row.settings.0)?;
            settings.images = BTreeMap::new();
            change.settings = Set(Json(settings.to_json()));
        } else {
            change.image = Set(None);
        }
        change.update(&**tx).await?;
    }
    Ok(())
}

/// Whether a version can be built again from its commit, with everything it needs. Not one from a
/// computer, and not one with an image from a registry: it can be gone there.
pub async fn is_from_git(
    db: &impl ConnectionTrait,
    service: &services::Model,
    row: &deploys::Model,
) -> Result<bool> {
    let source = SourceSpec::find(db, &service.id).await?;
    let git = source.is_some_and(|source| {
        !matches!(source.kind, SourceKind::Image | SourceKind::Upload | SourceKind::Inline)
    });
    let downloaded =
        is_stack(service) && !StackSettings::read(&row.settings.0)?.image_ids.is_empty();
    Ok(git && row.commit_sha.is_some() && !downloaded)
}

/// Gives up versions to make room on a full disk. Only `engine` does this. It has no route, but it
/// stands in the activity list.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RemoveVersions {
    pub service_id: String,
    pub deploy_ids: Vec<String>,
    /// For the record.
    pub why: String,
}

register_action!(RemoveVersions);

impl RemoveVersions {
    async fn rows(&self, tx: &WriteTx, service: &services::Model) -> Result<Vec<Version>> {
        let mut spare = spare(&**tx, service, 1, None).await?;
        spare.retain(|row| self.deploy_ids.contains(&row.id));
        if spare.is_empty() || spare.len() != self.deploy_ids.len() {
            return Err(Error::conflict("One of these versions is needed again."));
        }
        Ok(spare)
    }
}

#[async_trait]
impl Action for RemoveVersions {
    const NAME: &'static str = "versions.remove";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Risky;
    /// What was given up, with its images.
    type Output = Vec<String>;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let service = Found::find(&**tx, &self.service_id).await?.service;
        let rows = self.rows(tx, &service).await?;
        let numbers: Vec<i64> = rows.iter().map(|row| row.number).collect();
        Ok(Change {
            before: json!({ "versions_on_the_server": numbers }),
            after: json!({ "versions_on_the_server": [], "why": self.why }),
            warnings: vec!["Nobody can go back to these versions any more.".to_owned()],
        })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Vec<String>, Undo)> {
        let service = Found::find(&**tx, &self.service_id).await?.service;
        let rows = self.rows(tx, &service).await?;
        remove(tx, &service, &whole(&**tx, &rows).await?).await?;
        let reason = "Deploy the commit again to get this version back.".to_owned();
        Ok((rows.into_iter().map(|row| row.id).collect(), Undo::Impossible { reason }))
    }
}
