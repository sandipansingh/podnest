//! New env vars for the version that is live, without a new build. It is a deploy of its own, with
//! the same commit and a second name for the same image, so it is checked before visitors see it
//! and can be gone back from.

use super::*;

/// Gives the live version of an app the env vars that are saved now.
#[derive(Clone, Serialize, Deserialize)]
pub struct ApplyEnv {
    id: String,
    url_id: String,
    service_id: String,
    pub trigger: DeployTrigger,
    /// The person or key that asked for it.
    pub actor_id: Option<String>,
}

impl ApplyEnv {
    pub fn new(service_id: impl Into<String>) -> Self {
        Self {
            id: new_id("dep"),
            url_id: new_url_id(),
            service_id: service_id.into(),
            trigger: DeployTrigger::Manual,
            actor_id: None,
        }
    }

    /// The live version, if nothing but its env vars is in the way.
    async fn live(&self, tx: &WriteTx) -> Result<(Found, deploys::Model)> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        if found.service.kind != ServiceKind::App {
            return Err(Error::conflict("Only an app can get new env vars without a build."));
        }
        refuse_while_going_back(&**tx, &self.service_id).await?;
        let Some(live) = &found.service.live_deploy_id else {
            return Err(Error::conflict("Nothing is live yet. Deploy the app once."));
        };
        let (live, _) = find(tx, live).await?;
        previews::check_commit(&**tx, &self.service_id, live.commit_sha.as_deref()).await?;
        if found.service.auto_deploy_paused_at.is_some() {
            let message = "Automatic deploys of this app are paused, so a new version would not go \
                           live. Resume them first.";
            return Err(Error::conflict(message));
        }
        let runs = deploys::Entity::find()
            .filter(deploys::Column::ServiceId.eq(&*self.service_id))
            .filter(deploys::Column::State.is_in(RUNNING))
            .one(&**tx)
            .await?;
        if runs.is_some() {
            return Err(Error::conflict("Another deploy is not over yet. Wait for its end."));
        }
        Ok((found, live))
    }
}

register_action!(ApplyEnv);

#[async_trait]
impl Action for ApplyEnv {
    const NAME: &'static str = "deploys.apply_env";
    const PERMISSION: &'static str = "deploys.create";
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        Ok(found.place.target("deploy", &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (found, live) = self.live(tx).await?;
        let after = json!({
            "service": found.service.name,
            "new_env_vars_for_deploy": live.number,
            "commit_sha": live.commit_sha,
        });
        let warnings = power::stays_stopped(tx, &self.service_id).await?;
        Ok(Change { after, warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (found, live) = self.live(tx).await?;
        if deploy_times::opens_at(&**tx, &self.service_id, cx.clock.now_ms()).await?.is_some() {
            return Err(Error::conflict("This app is not deployed at this time."));
        }
        let pending = pending_changes::find(cx, &**tx, &found).await?;
        if let Some(why) = pending.needs_build {
            return Err(Error::conflict(why));
        }
        let last = deploys::Entity::find()
            .filter(deploys::Column::ServiceId.eq(&*self.service_id))
            .order_by_desc(deploys::Column::Number)
            .one(&**tx)
            .await?;
        let env = current_env(cx, &**tx, &found).await?;
        deploys::Entity::insert(deploys::ActiveModel {
            id: Set(self.id.clone()),
            service_id: Set(self.service_id.clone()),
            number: Set(last.map_or(0, |last| last.number) + 1),
            state: Set(DeployState::Queued),
            commit_sha: Set(live.commit_sha),
            commit_message: Set(live.commit_message),
            branch: Set(live.branch),
            url_id: Set(self.url_id.clone()),
            env_sealed: Set(Some(seal_env(cx, &self.id, &env)?)),
            // They also hold what the file in the repository says, which is not read again.
            settings: Set(live.settings),
            trigger: Set(self.trigger),
            actor_id: Set(self.actor_id.clone()),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        pending_changes::remember(cx, tx, &found, &self.id, &env).await;
        let payload = json!({ "handler": "deploy", "deploy_id": self.id, SAME_IMAGE: live.id });
        enqueue(cx, tx, &found, JobKind::Deploy, payload).await?;
        let reason = "A deploy cannot be taken back. Go back to an earlier one instead.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// In the job of a deploy: the ID of the deploy whose image it runs.
const SAME_IMAGE: &str = "same_image";

/// The deploy whose image this one runs. `None` if it makes its own.
pub async fn same_image_as(
    db: &impl ConnectionTrait,
    deploy: &deploys::Model,
) -> Result<Option<String>> {
    let jobs = jobs_of(db, deploy).await?;
    Ok(jobs.iter().find_map(|job| job.payload.0[SAME_IMAGE].as_str()).map(str::to_owned))
}
