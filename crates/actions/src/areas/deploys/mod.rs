//! Starting and stopping deploys, and going back. The work itself is done by jobs in `engine`.
//!
//! A job's payload is `{ "handler": "deploy" | "switch" | "rollback", "deploy_id": … }`. That of
//! a deploy can also have `"no_cache": true`.

mod address;
mod all;
mod apply_env;
mod from_hook;
mod hide;
mod paused;
mod power;
mod power_all;
pub mod turns;
mod undo;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret, new_id, secret::for_sealing};
use podnest_db::{
    WriteTx,
    entities::{deploys, env_vars, jobs},
    kinds::{DeployState, DeployTrigger, JobState, ScopeType, ServiceKind, SourceKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, Condition, ConnectionTrait, EntityTrait,
        IntoActiveModel, QueryFilter, QueryOrder, sea_query::Expr,
    },
    values::Sealed,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        backups::{refuse_while_going_back, warn_of_new_structure},
        deploy_times, deploy_waits,
        env_vars::{FromDatabase, FromStore, maybe_sealed, open, uses_others},
        pending_changes, previews,
        services::{AppSettings, Found, Reach, SourceSpec},
        teams::limits,
        volumes::{beside_folders, needs_for_version},
    },
    register_action,
};

pub use address::{Addresses, WAKE, Waking, can_open, may_wake, must_sleep, wake};
pub use all::{DeployAll, DeployedAll};
pub use apply_env::{ApplyEnv, same_image_as};
pub(crate) use from_hook::with_tag;
pub use from_hook::{LetHookChoose, choosers, tag_of};
pub use hide::{Hidden, hidden_of_deploy, hidden_of_service};
pub use paused::{holds, went_back};
pub(super) use power::restart_later;
pub use power::{POWER, RestartApp, StartApp, StopApp, is_stopped, set_stopped, stopped_apps};
pub use power_all::{StartAll, StopAll, SwitchedAll};
pub use undo::{UNDO, UndoDeploy};

/// Not over yet.
pub const RUNNING: [DeployState; 4] =
    [DeployState::Queued, DeployState::Building, DeployState::Starting, DeployState::Checking];

/// The env vars of one deploy, by name.
pub type DeployEnv = BTreeMap<String, EnvValue>;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EnvValue {
    #[serde(with = "for_sealing")]
    pub value: Secret,
    pub build_time: bool,
    /// Nobody may read it in a log. Deploys from before this was saved count as secret.
    #[serde(default = "yes")]
    pub secret: bool,
    /// Where `engine` still has to read the value, before anything uses it. Until then it is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store: Option<FromStore>,
    /// Which part of a database's address it is. It stays there after `engine` has read the value,
    /// which it does again whenever it starts this version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database: Option<FromDatabase>,
    /// What was typed, if it uses other env vars with `${{NAME}}`. `engine` puts their values into
    /// `value`, and does it again when one of them is new.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "maybe_sealed")]
    pub template: Option<Secret>,
}

impl EnvValue {
    /// As a person wrote it.
    pub(crate) fn typed(&self) -> &Secret {
        self.template.as_ref().unwrap_or(&self.value)
    }
}

fn yes() -> bool {
    true
}

/// The reason of a live version starts with this if only its command after going live failed.
pub const AFTER_FAILED: &str = "The command after going live failed";

/// Where an app listens if neither its settings nor its image say something else.
pub const PORT: u16 = 8080;

/// The port that a built deploy listens on.
pub fn port(row: &deploys::Model) -> u16 {
    row.settings.0["port"].as_u64().and_then(|port| port.try_into().ok()).unwrap_or(PORT)
}

/// Whether the app of a deploy speaks only HTTPS at `port`.
pub fn is_https(row: &deploys::Model) -> bool {
    row.settings.0["https_inside"] == true
}

/// The env vars that a deploy was made with. Only for `engine`.
pub fn open_env(cx: &Cx, deploy: &deploys::Model) -> Result<DeployEnv> {
    let Some(sealed) = &deploy.env_sealed else { return Ok(DeployEnv::new()) };
    let bytes = cx.secrets.open(sealed.as_str(), &env_place(&deploy.id))?;
    serde_json::from_slice(&bytes).internal()
}

/// Only for `engine`.
pub fn seal_env(cx: &Cx, deploy_id: &str, env: &DeployEnv) -> Result<Sealed> {
    let env = serde_json::to_vec(env).internal()?;
    Ok(cx.secrets.seal(&env, &env_place(deploy_id))?.into())
}

fn env_place(deploy_id: &str) -> String {
    format!("deploys:{deploy_id}")
}

/// Deploys the newest commit of a service's branch, or a chosen one.
#[derive(Clone, Serialize, Deserialize)]
pub struct CreateDeploy {
    id: String,
    url_id: String,
    service_id: String,
    commit_sha: Option<String>,
    /// Builds everything again, and the builds after it use what this one made.
    #[serde(default)]
    pub no_cache: bool,
    pub commit_message: Option<String>,
    /// From now on the app runs its image with this tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
    pub trigger: DeployTrigger,
    /// The person or key that asked for it.
    pub actor_id: Option<String>,
    /// It does not wait for the end of a time without deploys, see `areas/deploy_times`.
    #[serde(default)]
    pub at_any_time: bool,
}

impl CreateDeploy {
    /// The ID of the new deploy.
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn service_id(&self) -> &str {
        &self.service_id
    }

    pub fn commit_sha(&self) -> Option<&str> {
        self.commit_sha.as_deref()
    }

    /// Only for a deploy hook that may choose the version. Everyone else changes the source, which
    /// needs a permission of its own.
    pub fn with_tag(self, tag: Option<String>) -> Self {
        Self { tag, ..self }
    }

    pub fn new(service_id: impl Into<String>, commit_sha: Option<String>) -> Self {
        Self {
            id: new_id("dep"),
            url_id: new_url_id(),
            service_id: service_id.into(),
            commit_sha,
            no_cache: false,
            commit_message: None,
            tag: None,
            trigger: DeployTrigger::Manual,
            actor_id: None,
            at_any_time: false,
        }
    }
}

register_action!(CreateDeploy);

#[async_trait]
impl Action for CreateDeploy {
    const NAME: &'static str = "deploys.create";
    const PERMISSION: &'static str = "deploys.create";
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    /// Whoever chooses the commit chooses the code, which may even be from a stranger's fork.
    fn risk(&self) -> Risk {
        let chosen = self.commit_sha.is_some() || self.tag.is_some();
        if chosen { Risk::Risky } else { Self::RISK }
    }

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        Ok(found.place.target("deploy", &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let service = Found::find_active(&**tx, &self.service_id).await?.service;
        if !matches!(service.kind, ServiceKind::App | ServiceKind::Compose) {
            return Err(Error::NotBuiltYet);
        }
        let hex = |sha: &String| {
            (7..=64).contains(&sha.len()) && sha.chars().all(|c| c.is_ascii_hexdigit())
        };
        if !self.commit_sha.as_ref().is_none_or(hex) {
            return Err(Error::invalid("commit_sha", "This is not the ID of a commit."));
        }
        // A push is not refused, because nobody would repeat it. It waits in engine.
        if matches!(self.trigger, DeployTrigger::Manual | DeployTrigger::Api) {
            refuse_while_going_back(&**tx, &service.id).await?;
        }
        previews::check_commit(&**tx, &self.service_id, self.commit_sha.as_deref()).await?;
        let mut source = SourceSpec::find(&**tx, &self.service_id).await?.ok_or_else(|| {
            Error::conflict("Choose first where the code of this service comes from.")
        })?;
        if let Some(tag) = &self.tag {
            source = from_hook::with_tag(&source, tag)?;
        }
        if source.kind == SourceKind::Upload && self.commit_sha.is_some() {
            return Err(Error::invalid("commit_sha", "This app gets files, not commits."));
        }
        if source.kind == SourceKind::Inline && service.kind == ServiceKind::App {
            if self.commit_sha.is_some() {
                let message = "This app is built from a pasted Dockerfile, which has no commits.";
                return Err(Error::invalid("commit_sha", message));
            }
            if service.settings.0["dockerfile"].is_null() {
                let message = "Paste the Dockerfile of this app in its settings first.";
                return Err(Error::conflict(message));
            }
        }
        let mut after = json!({
            "service": service.name,
            "repo": source.repo,
            "branch": source.branch,
            "commit_sha": self.commit_sha,
            "no_cache": self.no_cache,
        });
        // A push brings its commit, which says more.
        if let (Some(message), DeployTrigger::Manual | DeployTrigger::Api) =
            (&self.commit_message, self.trigger)
        {
            after["message"] = json!(message);
        }
        let warnings = power::stays_stopped(tx, &self.service_id).await?;
        Ok(Change { after, warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        // Again, because previews start deploys from inside their own actions.
        previews::check_commit(&**tx, &self.service_id, self.commit_sha.as_deref()).await?;
        let found = Found::find_active(&**tx, &self.service_id).await?;
        let mut source = SourceSpec::find(&**tx, &self.service_id).await?;
        if let (Some(now), Some(tag)) = (&mut source, &self.tag) {
            *now = from_hook::with_tag(now, tag)?;
            from_hook::save_image(tx, &self.service_id, now).await?;
        }
        let last = deploys::Entity::find()
            .filter(deploys::Column::ServiceId.eq(&*self.service_id))
            .order_by_desc(deploys::Column::Number)
            .one(&**tx)
            .await?;
        // Only the newest one counts, so the older ones that have not started are skipped.
        let group = deploy_group(&self.service_id);
        // Those that wait for an image from GitHub are building, but their job waits.
        let waiting = jobs::Entity::find()
            .filter(jobs::Column::GroupKey.eq(&group))
            .filter(jobs::Column::State.eq(JobState::Waiting))
            .all(&**tx)
            .await?;
        let id = |job: jobs::Model| job.payload.0["deploy_id"].as_str().map(str::to_owned);
        let waiting: Vec<_> = waiting.into_iter().filter_map(id).collect();
        queue::cancel_waiting(tx, &group).await?;
        deploys::Entity::update_many()
            .col_expr(deploys::Column::State, Expr::value(DeployState::Canceled))
            .col_expr(deploys::Column::Reason, Expr::value(NEWER))
            .filter(deploys::Column::ServiceId.eq(&*self.service_id))
            .filter(
                Condition::any().add(deploys::Column::State.eq(DeployState::Queued)).add(
                    Condition::all()
                        .add(deploys::Column::State.eq(DeployState::Building))
                        .add(deploys::Column::Id.is_in(waiting)),
                ),
            )
            .exec(&**tx)
            .await?;

        let env = current_env(cx, &**tx, &found).await?;
        deploys::Entity::insert(deploys::ActiveModel {
            id: Set(self.id.clone()),
            service_id: Set(self.service_id.clone()),
            number: Set(last.map_or(0, |last| last.number) + 1),
            state: Set(DeployState::Queued),
            commit_sha: Set(self.commit_sha.clone()),
            commit_message: Set(self.commit_message.clone()),
            branch: Set(source.and_then(|source| source.branch)),
            url_id: Set(self.url_id.clone()),
            env_sealed: Set(Some(seal_env(cx, &self.id, &env)?)),
            settings: Set(found.service.settings.clone()),
            trigger: Set(self.trigger),
            actor_id: Set(self.actor_id.clone()),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        pending_changes::remember(cx, tx, &found, &self.id, &env).await;
        let mut payload = json!({ "handler": "deploy", "deploy_id": self.id });
        if self.no_cache {
            payload[NO_CACHE] = true.into();
        }
        deploy_waits::apps::note(tx, &self.service_id, &mut payload).await?;
        if self.at_any_time || !deploy_times::hold(cx, tx, &found, &payload).await? {
            // Not for one that waits itself, or nothing would go live meanwhile.
            if self.trigger == DeployTrigger::Push && newest_build_only(&found.service)? {
                stop_builds(tx, &group).await?;
            }
            enqueue(cx, tx, &found, JobKind::Deploy, payload).await?;
        }
        let reason = "A deploy cannot be taken back. Go back to an earlier one instead.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// Why a deploy was skipped.
const NEWER: &str = "A newer deploy was started.";

fn newest_build_only(service: &podnest_db::entities::services::Model) -> Result<bool> {
    Ok(service.kind == ServiceKind::App
        && AppSettings::read(&service.settings.0)?.newest_build_only)
}

/// Stops the builds that an older push started. One that has its image is left alone: its command
/// before going live may already change the database.
async fn stop_builds(tx: &WriteTx, group: &str) -> Result<()> {
    let running = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(group))
        .filter(jobs::Column::State.eq(JobState::Running))
        .all(&**tx)
        .await?;
    for job in running {
        let Some(id) = job.payload.0["deploy_id"].as_str() else { continue };
        let deploy = deploys::Entity::find_by_id(id).one(&**tx).await?;
        if let Some(deploy) = deploy.filter(|deploy| {
            deploy.state == DeployState::Building && deploy.trigger == DeployTrigger::Push
        }) {
            let mut deploy = deploy.into_active_model();
            deploy.state = Set(DeployState::Canceled);
            deploy.reason = Set(Some(NEWER.to_owned()));
            deploy.update(&**tx).await?;
            // A worker learns it with its next heartbeat, and stops.
            let mut job = job.into_active_model();
            job.state = Set(JobState::Canceled);
            job.update(&**tx).await?;
        }
    }
    Ok(())
}

/// The biggest upload that is accepted, gzipped.
pub const LARGEST_UPLOAD: u64 = 500 * 1024 * 1024;

/// What the server's disk keeps free: uploads and builds end before it. Then Podnest and the sites
/// go on.
pub const KEEP_FREE: u64 = 2 * 1024 * 1024 * 1024;

/// How many characters the message of a deploy may have.
pub const LONGEST_MESSAGE: usize = 1000;

/// The message that somebody gave a deploy. It is shown in place of the commit's. Without text
/// there is none.
pub fn message(text: Option<String>) -> Result<Option<String>> {
    let Some(text) = text.map(|text| text.trim().to_owned()).filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    if text.chars().count() > LONGEST_MESSAGE {
        let why = format!("The message can have up to {LONGEST_MESSAGE} characters.");
        return Err(Error::invalid("message", why));
    }
    // PostgreSQL cannot hold one of them, and nobody can see the others.
    if text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) {
        return Err(Error::invalid("message", "The message has characters that nobody can see."));
    }
    // By it `engine` knows a deploy of files.
    if text == UPLOADED {
        return Err(Error::invalid("message", "Podnest uses this message itself. Choose another."));
    }
    Ok(Some(text))
}

/// What a deploy of files shows in place of a commit's message.
pub const UPLOADED: &str = "Files from a computer";

/// The folder with everything that was uploaded. There is one folder in it for each service.
pub fn uploads(data_dir: &Path) -> PathBuf {
    data_dir.join("uploads")
}

/// Where `web` saves an upload, and `engine` finds it.
pub fn upload_file(data_dir: &Path, service_id: &str, deploy_id: &str) -> PathBuf {
    uploads(data_dir).join(service_id).join(format!("{deploy_id}.tgz"))
}

/// Deploys files that were sent from a computer. They are saved in [`upload_file`] first, under the
/// ID of the deploy, so a plan that waits for approval can only ever deploy what was sent with it.
#[derive(Clone, Serialize, Deserialize)]
pub struct UploadDeploy {
    pub deploy: CreateDeploy,
    /// Of the archive. For the record.
    pub size_bytes: u64,
    pub sha256: String,
}

impl UploadDeploy {
    pub fn new(service_id: impl Into<String>) -> Self {
        let mut deploy = CreateDeploy::new(service_id, None);
        deploy.commit_message = Some(UPLOADED.to_owned());
        Self { deploy, size_bytes: 0, sha256: String::new() }
    }

    /// The ID of the new deploy.
    pub fn id(&self) -> &str {
        &self.deploy.id
    }
}

register_action!(UploadDeploy);

#[async_trait]
impl Action for UploadDeploy {
    const NAME: &'static str = "deploys.upload";
    const PERMISSION: &'static str = "deploys.create";
    // It replaces the code of the app, which holds the app's secrets.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        self.deploy.target(tx).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        beside_folders(tx, &self.deploy.service_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let service = Found::find_active(&**tx, &self.deploy.service_id).await?.service;
        if service.kind != ServiceKind::App {
            return Err(Error::conflict("Files can only be deployed to an app."));
        }
        let source = SourceSpec::find(&**tx, &service.id).await?;
        if source.is_none_or(|source| source.kind != SourceKind::Upload) {
            return Err(Error::conflict(
                "This app gets its code from somewhere else. Change its source to uploaded files \
                 first.",
            ));
        }
        let after = json!({
            "service": service.name,
            "files": { "size_bytes": self.size_bytes, "sha256": self.sha256 },
        });
        let warnings = power::stays_stopped(tx, &self.deploy.service_id).await?;
        Ok(Change { after, warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        self.deploy.apply(cx, tx).await
    }
}

/// Stops a deploy that is not over. The live version stays as it is.
#[derive(Serialize, Deserialize)]
pub struct CancelDeploy {
    pub id: String,
}

register_action!(CancelDeploy);

#[async_trait]
impl Action for CancelDeploy {
    const NAME: &'static str = "deploys.cancel";
    // Whoever may start one may stop one.
    const PERMISSION: &'static str = "deploys.create";
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let (deploy, found) = find(tx, &self.id).await?;
        Ok(found.place.target("deploy", deploy.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (deploy, _) = find(tx, &self.id).await?;
        if !RUNNING.contains(&deploy.state) {
            return Err(Error::conflict("This deploy is already over."));
        }
        Ok(Change {
            before: json!({ "state": deploy.state }),
            after: json!({ "state": DeployState::Canceled }),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (deploy, _) = find(tx, &self.id).await?;
        let open = Condition::any()
            .add(jobs::Column::State.eq(JobState::Waiting))
            .add(jobs::Column::State.eq(JobState::Running));
        let open = jobs::Entity::find()
            .filter(jobs::Column::GroupKey.eq(deploy_group(&deploy.service_id)))
            .filter(open)
            .all(&**tx)
            .await?;
        for job in open.into_iter().filter(|job| job.payload.0["deploy_id"] == *self.id) {
            // A worker learns it with its next heartbeat, and stops.
            let mut job = job.into_active_model();
            job.state = Set(JobState::Canceled);
            job.update(&**tx).await?;
        }
        let mut deploy = deploy.into_active_model();
        deploy.state = Set(DeployState::Canceled);
        deploy.reason = Set(Some("It was stopped by a person.".to_owned()));
        deploy.update(&**tx).await?;
        let reason = "A stopped deploy cannot go on. Start a new one.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// Makes an earlier deploy live again. New ones are still built, but wait until someone resumes.
#[derive(Serialize, Deserialize)]
pub struct Rollback {
    pub deploy_id: String,
}

register_action!(Rollback);

#[async_trait]
impl Action for Rollback {
    const NAME: &'static str = "deploys.rollback";
    const PERMISSION: &'static str = "deploys.rollback";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let (deploy, found) = find(tx, &self.deploy_id).await?;
        Ok(found.place.target("deploy", deploy.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let (deploy, _) = find(tx, &self.deploy_id).await?;
        needs_for_version(tx, &deploy.service_id, &deploy.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (deploy, found) = find(tx, &self.deploy_id).await?;
        if deploy.state != DeployState::Ready {
            return Err(Error::conflict("Only a deploy that was ready can go live again."));
        }
        if found.service.live_deploy_id.as_deref() == Some(&*deploy.id) {
            return Err(Error::conflict("This deploy is already live."));
        }
        if found.service.kind == ServiceKind::Template {
            return Err(Error::conflict(
                "The old version may not understand data that a newer one has changed. Restore a \
                 backup instead.",
            ));
        }
        refuse_while_going_back(&**tx, &found.service.id).await?;
        let is_public = Reach::of(&found.service) == Reach::Public;
        let live = found.service.live_deploy_id;
        let mut warnings = vec!["New deploys wait until you resume automatic deploys.".to_owned()];
        warnings.extend(warn_of_new_structure(tx, live.as_deref(), &deploy).await?);
        if is_public && Reach::opens_no_port(&deploy) {
            warnings
                .push("This version opens no port, so visitors cannot open the app.".to_owned());
        }
        Ok(Change {
            before: json!({ "live_deploy_id": live }),
            after: json!({ "live_deploy_id": deploy.id, "number": deploy.number }),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (deploy, found) = find(tx, &self.deploy_id).await?;
        limits::hold_version(tx, &found.service, &deploy).await?;
        queue::cancel_waiting(tx, &switch_group(&deploy.service_id)).await?;
        let payload = json!({ "handler": "rollback", "deploy_id": deploy.id });
        enqueue(cx, tx, &found, JobKind::Switch, payload).await?;
        let mut service = found.service.into_active_model();
        service.auto_deploy_paused_at = Set(Some(cx.clock.now_ms()));
        service.update(&**tx).await?;
        let reason = "Go to the other deploy, or resume automatic deploys.".to_owned();
        Ok((Ref { id: deploy.id }, Undo::Impossible { reason }))
    }
}

/// Lets new deploys go live by themselves again, after going back.
#[derive(Serialize, Deserialize)]
pub struct ResumeDeploys {
    pub service_id: String,
    /// Makes the newest ready deploy live now, instead of waiting for the next push.
    pub publish_newest: bool,
}

register_action!(ResumeDeploys);

#[async_trait]
impl Action for ResumeDeploys {
    const NAME: &'static str = "deploys.resume";
    const PERMISSION: &'static str = "deploys.rollback";
    /// Going back may have been because of a hole in the newer version.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        match self.newest(tx).await? {
            Some(newest) if self.publish_newest => {
                needs_for_version(tx, &self.service_id, &newest.id).await
            }
            _ => Ok(Vec::new()),
        }
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let service = Found::find_active(&**tx, &self.service_id).await?.service;
        if service.auto_deploy_paused_at.is_none() {
            return Err(Error::conflict("Automatic deploys are not paused."));
        }
        refuse_while_going_back(&**tx, &service.id).await?;
        let newest = if self.publish_newest { self.newest(tx).await? } else { None };
        Ok(Change {
            before: json!({ "paused": true, "live_deploy_id": service.live_deploy_id }),
            after: json!({
                "paused": false,
                "live_deploy_id": newest.map(|deploy| deploy.id).or(service.live_deploy_id),
            }),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        if self.publish_newest
            && let Some(newest) = self.newest(tx).await?
        {
            limits::hold_version(tx, &found.service, &newest).await?;
            queue::cancel_waiting(tx, &switch_group(&self.service_id)).await?;
            let payload = json!({ "handler": "switch", "deploy_id": newest.id });
            enqueue(cx, tx, &found, JobKind::Switch, payload).await?;
        }
        let mut service = found.service.into_active_model();
        service.auto_deploy_paused_at = Set(None);
        service.update(&**tx).await?;
        let reason = "Go back to an earlier deploy to pause automatic deploys.".to_owned();
        Ok((Ref { id: self.service_id.clone() }, Undo::Impossible { reason }))
    }
}

impl ResumeDeploys {
    async fn newest(&self, tx: &WriteTx) -> Result<Option<deploys::Model>> {
        let ready = deploys::Entity::find()
            .filter(deploys::Column::ServiceId.eq(&*self.service_id))
            .filter(deploys::Column::State.eq(DeployState::Ready))
            .order_by_desc(deploys::Column::Number);
        Ok(ready.one(&**tx).await?)
    }
}

async fn find(tx: &WriteTx, id: &str) -> Result<(deploys::Model, Found)> {
    let missing = || Error::not_found("deploy");
    let deploy = deploys::Entity::find_by_id(id).one(&**tx).await?.ok_or_else(missing)?;
    let found = Found::find_active(&**tx, &deploy.service_id).await.map_err(|_| missing())?;
    Ok((deploy, found))
}

/// Deploys of one service are built one after the other.
pub fn deploy_group(service_id: &str) -> String {
    format!("deploy:{service_id}")
}

/// Apart from the builds, so that going back never waits for one.
pub fn switch_group(service_id: &str) -> String {
    format!("switch:{service_id}")
}

/// The handler and the start of the group of the job that looks whether an old version has finished
/// its work. The payload holds the `deploy_id`.
pub const ENDING: &str = "ending";

/// In the job of a deploy.
const NO_CACHE: &str = "no_cache";

/// Whether a deploy was asked for without the build cache. Its first job says it, also when a later
/// one goes on with it.
pub async fn is_without_cache(db: &impl ConnectionTrait, deploy: &deploys::Model) -> Result<bool> {
    Ok(jobs_of(db, deploy).await?.iter().any(|job| job.payload.0[NO_CACHE] == true))
}

async fn jobs_of(db: &impl ConnectionTrait, deploy: &deploys::Model) -> Result<Vec<jobs::Model>> {
    // IDs begin with their time, and the job is made after the deploy got its own.
    let since = deploy.id.split_once('_').map_or("", |(_, time)| time);
    let jobs = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(deploy_group(&deploy.service_id)))
        .filter(jobs::Column::Id.gte(format!("job_{since}")))
        .all(db)
        .await?;
    Ok(jobs.into_iter().filter(|job| job.payload.0["deploy_id"] == *deploy.id).collect())
}

async fn enqueue(
    cx: &Cx,
    tx: &WriteTx,
    found: &Found,
    kind: JobKind,
    payload: Value,
) -> Result<()> {
    let service_id = &found.service.id;
    let deploy = kind == JobKind::Deploy;
    let group = if deploy { deploy_group(service_id) } else { switch_group(service_id) };
    let job = NewJob {
        kind,
        payload,
        server_id: found.service.server_id.clone(),
        group_key: Some(group),
        run_at_ms: cx.clock.now_ms(),
    };
    queue::enqueue(tx, job).await?;
    Ok(())
}

/// Gives a deploy that waited what one made now would get.
pub(super) async fn renew(
    cx: &Cx,
    tx: &WriteTx,
    found: &Found,
    deploy: deploys::Model,
) -> Result<()> {
    let env = current_env(cx, &**tx, found).await?;
    let sealed = seal_env(cx, &deploy.id, &env)?;
    pending_changes::remember(cx, tx, found, &deploy.id, &env).await;
    let mut deploy = deploy.into_active_model();
    deploy.env_sealed = Set(Some(sealed));
    deploy.settings = Set(found.service.settings.clone());
    deploy.reason = Set(None);
    deploy.update(&**tx).await?;
    Ok(())
}

/// What a deploy made now would get. The nearest one wins: service, environment, project, team.
pub(crate) async fn current_env(
    cx: &Cx,
    db: &impl ConnectionTrait,
    found: &Found,
) -> Result<DeployEnv> {
    let mut env = DeployEnv::new();
    // First, so that what a person sets wins.
    if let Some(number) = previews::number_of(db, &found.service.environment_id).await? {
        let value = number.to_string().into();
        let value = EnvValue {
            value,
            build_time: true,
            secret: false,
            store: None,
            database: None,
            template: None,
        };
        env.insert(previews::NUMBER.to_owned(), value);
    }
    let fork = previews::is_fork(db, &found.service.id).await?;
    let swap = previews::Swap::find(cx, db, &found.service.id).await?;
    for (scope_type, scope_id) in scopes(found) {
        // A stranger's code gets only what a person set for it on purpose.
        if fork && scope_type != ScopeType::Service {
            continue;
        }
        let vars = env_vars::Entity::find()
            .filter(env_vars::Column::ScopeType.eq(scope_type))
            .filter(env_vars::Column::ScopeId.eq(scope_id))
            .all(db)
            .await?;
        for var in vars {
            let mut value = open(cx, &var)?.unwrap_or_else(|| "".into());
            // The own ones were changed when they were copied. These can come later.
            if let Some(swap) = &swap
                && matches!(scope_type, ScopeType::Team | ScopeType::Project)
            {
                value = swap.apply(&var.name, value.expose()).into();
            }
            let mut database = FromDatabase::of(&var);
            if let (Some(from), Some(swap)) = (&mut database, &swap)
                && let Some(own) = swap.own_instead_of(&from.database_id)
            {
                from.database_id = own;
            }
            let store = FromStore::of(&var);
            // What another system gives is not ours to read.
            let is_typed = store.is_none() && database.is_none();
            let template = (is_typed && uses_others(value.expose())).then(|| value.clone());
            let value = EnvValue {
                value,
                build_time: var.build_time,
                secret: var.secret,
                store,
                database,
                template,
            };
            env.insert(var.name, value);
        }
    }
    Ok(env)
}

/// Everything a service gets env vars from. Later ones win.
pub fn scopes(found: &Found) -> [(ScopeType, &str); 4] {
    [
        (ScopeType::Team, &found.place.project.team_id),
        (ScopeType::Project, &found.place.project.id),
        (ScopeType::Environment, &found.place.environment.id),
        (ScopeType::Service, &found.service.id),
    ]
}

/// 10 random characters for the address of one deploy. Whoever has the address can open it, so it
/// must not be possible to guess.
pub(crate) fn new_url_id() -> String {
    const LETTERS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut bytes = [0u8; 10];
    getrandom::fill(&mut bytes).expect("the system gives random numbers");
    bytes.iter().map(|byte| char::from(LETTERS[usize::from(byte % 32)])).collect()
}
