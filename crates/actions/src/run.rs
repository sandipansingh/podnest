use std::sync::Arc;

use async_trait::async_trait;
use podnest_core::{Clock, Error, Result, Secret, SecretBox, new_id};
use podnest_db::{
    Db, WriteTx,
    entities::{plans, settings, undo_steps},
    kinds::PlanState,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        sea_query::Expr,
    },
};
use serde::{Serialize, de::DeserializeOwned};

use crate::{
    Access, Actor, ActorKind, Change, Feature, Features, GIVE_ACCESS, Registry, Target, Undo, audit::record_at,
    plan, registry::AnyAction,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Risk {
    Safe,
    /// Can lose data or take something offline. An AI needs a person's approval for it.
    Risky,
}

/// One kind of change. Its fields are what the change needs, and are saved sealed for plans and
/// undo. A `Secret` field needs `#[serde(with = "podnest_core::secret::for_sealing")]`.
///
/// An action that makes something new holds the ID of it, so that the plan, the audit record and
/// the result all name the same thing.
#[async_trait]
pub trait Action: Serialize + DeserializeOwned + Send + Sync + 'static {
    /// Such as `projects.rename`. The start is the area. Never change it once released, because
    /// saved plans and undo steps use it.
    const NAME: &'static str;
    /// Such as `projects.update`.
    const PERMISSION: &'static str;
    const RISK: Risk;
    /// Whether an Owner may let an AI do this without approval, with the setting
    /// `mcp.allowed_actions`. Only for a risky action that a person can take back. Never for one
    /// that shows or changes a secret, decides what code runs, gives anyone access or changes what
    /// an AI may do.
    const AI_MAY_BE_ALLOWED: bool = false;
    type Output: Serialize + Send;

    /// Only for an action whose risk depends on what it was given. It may be higher than `RISK`,
    /// never lower.
    fn risk(&self) -> Risk {
        Self::RISK
    }

    /// Where the change belongs. Decides who may make it.
    async fn target(&self, tx: &WriteTx) -> Result<Target>;

    /// More permissions that this needs, each with where it is needed. An action that hands out
    /// permissions names every one of them here, so that nobody gives away more than they have.
    /// A name may be a pattern, such as `projects.*`.
    ///
    /// Undo and approving a plan check them again, so do not check them in a route instead.
    async fn needs(&self, _tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Ok(Vec::new())
    }

    /// The features it cannot do without, for what it was given. One of them has to be on. Empty if
    /// it works in every version, which goes for every way out: stopping, taking back, removing.
    async fn needs_feature(&self, _tx: &WriteTx) -> Result<Vec<Feature>> {
        Ok(Vec::new())
    }

    /// What would happen, without doing it. Also the place to refuse wrong input. The same state
    /// must give the same answer, because a plan is only carried out if nothing has changed.
    async fn preview(&self, tx: &WriteTx) -> Result<Change>;

    /// New values that `preview` must not show, such as the one of an env var, each with a name for
    /// it. Whoever may approve the plan can look at them first, which is recorded.
    fn hidden(&self) -> Vec<(&'static str, Secret)> {
        Vec::new()
    }

    /// Makes the change. If it fails, everything it wrote is undone.
    ///
    /// Work outside the database, such as starting a container, belongs in a job that is saved
    /// here with `podnest_db::queue::enqueue`.
    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Self::Output, Undo)>;
}

#[derive(Debug)]
pub enum Outcome<T> {
    Done {
        value: T,
        /// What `undo` needs.
        audit_event_id: String,
    },
    /// A person has to approve it first.
    Waiting { plan_id: String, change: Change },
}

/// What every change needs. Cloning it is cheap.
#[derive(Clone)]
pub struct Cx {
    pub db: Db,
    pub secrets: Arc<SecretBox>,
    pub clock: Arc<dyn Clock>,
    pub registry: Arc<Registry>,
    pub features: Features,
}

/// Makes a change: checks the permission, does it, and writes the record and the undo step, all in
/// one transaction.
pub async fn run<A: Action>(cx: &Cx, actor: &Actor, action: A) -> Result<Outcome<A::Output>> {
    let tx = cx.db.begin_write().await?;
    let result = async {
        let (target, change) = check(cx, &tx, actor, &action).await?;
        if needs_approval(&tx, actor, &action).await? {
            return Ok(plan::save(cx, &tx, actor, &action, None, &target, change).await?);
        }
        let (value, undo) = action.apply(cx, &tx).await?;
        let event = finish(cx, &tx, actor, A::NAME, &target, &change, undo, None).await?;
        Ok(Outcome::Done { value, audit_event_id: event })
    }
    .await;
    settle(cx, tx, actor, result).await
}

/// Shows what a change would do. Checks the permission, but writes nothing.
pub async fn preview<A: Action>(cx: &Cx, actor: &Actor, action: A) -> Result<Change> {
    let tx = cx.db.begin_write().await?;
    let (_, change) = check(cx, &tx, actor, &action).await.map_err(Stop::into_error)?;
    Ok(change)
}

/// Why a change did not happen, and what is written down about it.
pub(crate) enum Stop {
    /// The permission is missing. This is recorded.
    Refused {
        event: String,
        target: Box<Target>,
        error: Error,
    },
    /// A plan that can no longer be carried out.
    Plan {
        plan_id: String,
        state: PlanState,
        error: Error,
    },
    Failed(Error),
}

impl Stop {
    /// For a preview, which writes nothing down.
    pub(crate) fn into_error(self) -> Error {
        match self {
            Self::Refused { error, .. } | Self::Plan { error, .. } | Self::Failed(error) => error,
        }
    }
}

impl<E: Into<Error>> From<E> for Stop {
    fn from(error: E) -> Self {
        Self::Failed(error.into())
    }
}

/// Finds the target, checks the permission and shows the change.
pub(crate) async fn check(
    cx: &Cx,
    tx: &WriteTx,
    actor: &Actor,
    action: &dyn AnyAction,
) -> Result<(Target, Change), Stop> {
    let entry = action.entry();
    let target = action.find_target(tx).await?;
    let access = Access::load(&**tx, actor, cx.clock.now_ms()).await?;
    require(&access, entry.permission, entry.name, &target)?;
    for (permission, target) in action.find_needs(tx).await? {
        require(&access, &permission, entry.name, &target)?;
    }
    cx.features.check(&action.find_features(tx).await?)?;
    let change = action.show(tx).await?;
    Ok((target, change))
}

/// `event` is what the refusal is recorded as.
pub(crate) fn require(
    access: &Access,
    permission: &str,
    event: &str,
    target: &Target,
) -> Result<(), Stop> {
    if access.allows(permission, target) {
        return Ok(());
    }
    let mut target = target.clone();
    let error = if access.sees_team(&target.team_id) && permission == GIVE_ACCESS {
        Error::conflict("Your own access here ends by itself, so you cannot give any to others.")
    } else if access.sees_team(&target.team_id) {
        Error::Forbidden { permission: permission.to_owned() }
    } else {
        // Someone from another team must not learn that it exists. Nor may they fill that team's
        // audit log, so the record belongs to no team.
        target.team_id.clear();
        Error::not_found(target.kind)
    };
    Err(Stop::Refused { event: format!("{event}.refused"), target: Box::new(target), error })
}

pub(crate) async fn needs_approval(
    tx: &WriteTx,
    actor: &Actor,
    action: &dyn AnyAction,
) -> Result<bool> {
    let entry = action.entry();
    if actor.kind != ActorKind::Mcp || action.actual_risk() == Risk::Safe {
        return Ok(false);
    }
    // Checked here too, because the setting may come from an older version or be written by hand.
    if !entry.ai_may_be_allowed {
        return Ok(true);
    }
    let setting = settings::Entity::find()
        .filter(settings::Column::Key.eq("mcp.allowed_actions"))
        .one(&**tx)
        .await?;
    let allowed = setting.and_then(|setting| setting.value).unwrap_or_default().0;
    Ok(!allowed.as_array().is_some_and(|names| names.iter().any(|name| name == entry.name)))
}

/// Writes the record and the undo step of a change that was made. `undo_of` is the record that the
/// change takes back, if it is an undo.
#[expect(clippy::too_many_arguments)]
pub(crate) async fn finish(
    cx: &Cx,
    tx: &WriteTx,
    actor: &Actor,
    event: &str,
    target: &Target,
    change: &Change,
    undo: Undo,
    undo_of: Option<&str>,
) -> Result<String> {
    let event_id = record_at(tx, cx.clock.now_ms(), actor, event, target, change).await?;
    let id = new_id("undo");
    let mut step = undo_steps::ActiveModel {
        id: Set(id.clone()),
        audit_event_id: Set(event_id.clone()),
        ..Default::default()
    };
    match undo {
        Undo::Run { action, args, expects } => {
            let seal = |value: serde_json::Value, column: &str| {
                let place = format!("undo_steps.{column}:{id}");
                cx.secrets.seal(value.to_string().as_bytes(), &place).map(Into::into)
            };
            step.action = Set(Some(action.to_owned()));
            step.args_sealed = Set(Some(seal(args, "args")?));
            step.expects_sealed = Set(Some(seal(expects, "expects")?));
        }
        Undo::Impossible { reason } => step.impossible_reason = Set(Some(reason)),
    }
    undo_steps::Entity::insert(step).exec_without_returning(&**tx).await?;

    if let Some(undone) = undo_of {
        let step = undo_steps::Entity::find()
            .filter(undo_steps::Column::AuditEventId.eq(undone))
            .one(&**tx)
            .await?
            .ok_or_else(|| Error::not_found("record"))?;
        let mut step = step.into_active_model();
        step.undone_by_event_id = Set(Some(event_id.clone()));
        step.update(&**tx).await?;
    }
    Ok(event_id)
}

/// Saves everything, or nothing except the refusal.
pub(crate) async fn settle<T>(
    cx: &Cx,
    tx: WriteTx,
    actor: &Actor,
    result: Result<T, Stop>,
) -> Result<T> {
    match result {
        Ok(value) => {
            tx.commit().await?;
            Ok(value)
        }
        Err(Stop::Failed(error)) => Err(error),
        Err(Stop::Refused { event, target, error }) => {
            // Its lock has to be free before the next write can start.
            drop(tx);
            let tx = cx.db.begin_write().await?;
            let now = cx.clock.now_ms();
            record_at(&tx, now, actor, &event, &target, &Change::default()).await?;
            tx.commit().await?;
            Err(error)
        }
        Err(Stop::Plan { plan_id, state, error }) => {
            drop(tx);
            let tx = cx.db.begin_write().await?;
            // Someone else may have decided it in the meantime. Then that stands.
            plans::Entity::update_many()
                .col_expr(plans::Column::State, Expr::value(state))
                .filter(plans::Column::Id.eq(plan_id))
                .filter(plans::Column::State.eq(PlanState::Waiting))
                .exec(&*tx)
                .await?;
            tx.commit().await?;
            Err(error)
        }
    }
}
