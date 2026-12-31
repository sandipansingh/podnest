//! One deploy at a chosen time. It is a normal deploy, asked for at that moment by the same person,
//! so it gets the newest commit and settings, and everything is checked then.

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::deploys,
    kinds::DeployTrigger,
    queue::{self, JobKind, NewJob},
    sea_orm::{ConnectionTrait, EntityTrait},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{actor, deployable, quiet, read, write};
use crate::{
    Action, Actor, Change, Cx, LOCAL_SERVER, Outcome, Ref, Risk, Target, Undo,
    areas::{deploys::CreateDeploy, services::Found},
    register_action, run,
};

/// The handler of the job that comes at the chosen time. `engine` calls [`run_plan`].
pub const RUN_PLAN: &str = "deploy_times.plan";

const KEY: &str = "deploy_plan:";
const MINUTE_MS: i64 = 60 * 1000;
const MOST_DAYS: i64 = 60;
/// If Podnest was off at the chosen time, it may be the middle of the day when it is back.
const LATE_MS: i64 = 60 * MINUTE_MS;

fn key(service_id: &str) -> String {
    format!("{KEY}{service_id}")
}

/// A deploy that somebody planned.
#[derive(Clone, Serialize, Deserialize)]
pub struct Planned {
    pub id: String,
    pub at: i64,
    pub deploy: CreateDeploy,
    /// Why it did not start.
    pub error: Option<String>,
}

/// The planned deploy of an app. It stays there if it could not start.
pub async fn planned(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Planned>> {
    read(db, key(service_id)).await
}

async fn save(cx: &Cx, tx: &WriteTx, service_id: &str, plan: Option<&Planned>) -> Result<()> {
    write(tx, key(service_id), plan.map(serde_json::to_value).transpose().internal()?).await?;
    let group = key(service_id);
    queue::cancel_waiting(tx, &group).await?;
    if let Some(plan) = plan.filter(|plan| plan.error.is_none()) {
        let job = NewJob {
            kind: JobKind::Check,
            payload: json!({ "handler": RUN_PLAN, "service_id": service_id, "plan_id": plan.id }),
            server_id: LOCAL_SERVER.to_owned(),
            group_key: Some(group),
            run_at_ms: plan.at.max(cx.clock.now_ms()),
        };
        queue::enqueue(tx, job).await?;
    }
    Ok(())
}

/// What a person sees of it.
fn shown(plan: Option<&Planned>) -> serde_json::Value {
    let plan = plan.map(|plan| json!({ "at": plan.at, "commit_sha": plan.deploy.commit_sha() }));
    json!({ "planned_deploy": plan })
}

/// The undo of a change that had this plan before.
fn back_to(service_id: &str, before: Option<Planned>, now: Option<&Planned>) -> Undo {
    let expects = shown(now);
    match before {
        Some(plan) => {
            Undo::Run { action: PlanDeploy::NAME, args: json!({ "plan": plan }), expects }
        }
        None => {
            let args = json!({ "service_id": service_id });
            Undo::Run { action: UnplanDeploy::NAME, args, expects }
        }
    }
}

/// Deploys an app once at a chosen time. It replaces the one that was planned before.
#[derive(Serialize, Deserialize)]
pub struct PlanDeploy {
    plan: Planned,
}

impl PlanDeploy {
    /// `actor` is the one who asks, and the deploy is made in their name.
    pub fn new(service_id: &str, at: i64, commit_sha: Option<String>, actor: &Actor) -> Self {
        let mut deploy = CreateDeploy::new(service_id, commit_sha);
        deploy.trigger = DeployTrigger::Schedule;
        deploy.actor_id = Some(actor.id.clone());
        Self { plan: Planned { id: new_id("pln"), at, deploy, error: None } }
    }
}

register_action!(PlanDeploy);

#[async_trait]
impl Action for PlanDeploy {
    const NAME: &'static str = "deploy_times.plan";
    const PERMISSION: &'static str = "deploys.create";
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    fn risk(&self) -> Risk {
        self.plan.deploy.risk()
    }

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, self.plan.deploy.service_id()).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let service_id = self.plan.deploy.service_id();
        deployable(tx, service_id).await?;
        let warnings = self.plan.deploy.preview(tx).await?.warnings;
        if let Some(quiet) = quiet(&**tx, service_id).await?
            && let Some(opens) = quiet.opens_at(self.plan.at)
        {
            let message = format!(
                "This app is not deployed at that time. The next time is {}.",
                quiet.in_words(opens)
            );
            return Err(Error::invalid("at", message));
        }
        Ok(Change {
            before: shown(planned(&**tx, service_id).await?.as_ref()),
            after: shown(Some(&self.plan)),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let now = cx.clock.now_ms();
        if self.plan.at <= now {
            return Err(Error::invalid("at", "This time is over. Choose a later one."));
        }
        if self.plan.at > now + MOST_DAYS * 24 * 60 * MINUTE_MS {
            let message = format!("Choose a time in the next {MOST_DAYS} days.");
            return Err(Error::invalid("at", message));
        }
        let service_id = self.plan.deploy.service_id();
        let before = planned(&**tx, service_id).await?;
        let plan = Planned { error: None, ..self.plan.clone() };
        save(cx, tx, service_id, Some(&plan)).await?;
        Ok((Ref { id: service_id.to_owned() }, back_to(service_id, before, Some(&plan))))
    }
}

/// Takes away the planned deploy of an app.
#[derive(Serialize, Deserialize)]
pub struct UnplanDeploy {
    pub service_id: String,
}

register_action!(UnplanDeploy);

#[async_trait]
impl Action for UnplanDeploy {
    const NAME: &'static str = "deploy_times.unplan";
    // Whoever may plan one may take it away.
    const PERMISSION: &'static str = "deploys.create";
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = planned(&**tx, &self.service_id).await?;
        if before.is_none() {
            return Err(Error::conflict("No deploy is planned."));
        }
        Ok(Change { before: shown(before.as_ref()), after: shown(None), warnings: Vec::new() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let before = planned(&**tx, &self.service_id).await?;
        save(cx, tx, &self.service_id, None).await?;
        Ok((Ref { id: self.service_id.clone() }, back_to(&self.service_id, before, None)))
    }
}

/// Starts a planned deploy when its time has come. Whoever planned it must still be allowed to. If
/// it cannot start, the plan says why.
pub async fn run_plan(cx: &Cx, service_id: &str, plan_id: &str) -> Result<()> {
    let db = cx.db.read();
    let plan = planned(db, service_id).await?;
    let Some(mut plan) = plan.filter(|plan| plan.id == plan_id && plan.error.is_none()) else {
        return Ok(());
    };
    // After a crash it may have been made already.
    let made = deploys::Entity::find_by_id(plan.deploy.id()).one(db).await?.is_some();
    let result = if made {
        Ok(())
    } else if cx.clock.now_ms() > plan.at + LATE_MS {
        Err(Error::conflict("Podnest was off at that time."))
    } else {
        let id = plan.deploy.actor_id.clone().unwrap_or_default();
        match run(cx, &actor(db, &id).await?, plan.deploy.clone()).await {
            Ok(Outcome::Done { .. }) => Ok(()),
            Ok(_) => Err(Error::conflict("It would have needed an approval.")),
            Err(Error::Forbidden { .. } | Error::NotFound { .. }) => Err(Error::conflict(
                "Whoever planned this deploy may not deploy this app any more.",
            )),
            Err(error) => Err(error),
        }
    };
    let tx = cx.db.begin_write().await?;
    // Somebody may have planned another one meanwhile.
    if planned(&*tx, service_id).await?.is_none_or(|now| now.id != plan.id) {
        return Ok(());
    }
    plan.error = result.err().map(|error| error.public_message());
    save(cx, &tx, service_id, plan.error.is_some().then_some(&plan)).await?;
    tx.commit().await?;
    Ok(())
}
