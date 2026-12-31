use std::time::Duration;

use podnest_core::{Error, OrInternal, Result, Secret, new_id};
use podnest_db::{
    WriteTx,
    entities::{self, plans},
    kinds::PlanState,
    sea_orm::{
        ActiveValue::Set, ColumnTrait, EntityTrait, IdenStatic, Iterable, QueryFilter, QuerySelect,
        sea_query::Expr,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Access, Actor, ActorKind, Change, Cx, Outcome, Target,
    audit::record_at,
    registry::AnyAction,
    run::{Stop, check, finish, require, settle},
    undo::open_step,
};

const EXPIRES_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
const APPROVE: &str = "plans.approve";
/// Only the name of the record. It needs the same permissions as approving.
const REVEAL: &str = "plans.reveal";

/// What is sealed in a plan.
#[derive(Serialize, Deserialize)]
struct Asked {
    args: Value,
    /// The record that this takes back, if it is an undo.
    undo_of: Option<String>,
}

pub(crate) async fn save<T>(
    cx: &Cx,
    tx: &WriteTx,
    actor: &Actor,
    action: &dyn AnyAction,
    undo_of: Option<&str>,
    target: &Target,
    change: Change,
) -> Result<Outcome<T>> {
    let id = new_id("plan");
    // What a part belongs to, such as the app of an env var. A removed one has only `before`.
    let side = if change.after.is_null() { &change.before } else { &change.after };
    let scope_name = name_of(tx, side["scope_id"].as_str()).await?;
    let mut target_name = name_of(tx, target.id.as_deref()).await?;
    if target_name.is_none() && target.id.is_some() {
        // It does not exist yet, so only the change knows its name.
        target_name = change.after["name"].as_str().map(str::to_owned);
    }
    let name = action.entry().name;
    let now = cx.clock.now_ms();
    let asked = Asked { args: action.args()?, undo_of: undo_of.map(str::to_owned) };
    let asked = serde_json::to_vec(&asked).internal()?;
    plans::Entity::insert(plans::ActiveModel {
        id: Set(id.clone()),
        team_id: Set(target.team_id.clone()),
        project_id: Set(target.project_id.clone()),
        project_name: Set(name_of(tx, target.project_id.as_deref()).await?),
        environment_id: Set(target.environment_id.clone()),
        environment_name: Set(name_of(tx, target.environment_id.as_deref()).await?),
        target_type: Set(target.kind.to_owned()),
        target_id: Set(target.id.clone()),
        target_name: Set(target_name),
        scope_name: Set(scope_name),
        undo_of: Set(undo_of.map(str::to_owned)),
        hidden_value: Set(undo_of.is_none() && !action.hidden_values().is_empty()),
        actor_type: Set(actor.kind.as_str().to_owned()),
        actor_id: Set(actor.id.clone()),
        action: Set(name.to_owned()),
        args_sealed: Set(cx.secrets.seal(&asked, &place(&id))?.into()),
        preview: Set(Json(serde_json::to_value(&change).internal()?)),
        state: Set(PlanState::Waiting),
        expires_at: Set(now + EXPIRES_AFTER.as_millis() as i64),
        ..Default::default()
    })
    .exec_without_returning(&**tx)
    .await?;
    record_at(tx, now, actor, &format!("{name}.waiting"), target, &change).await?;
    Ok(Outcome::Waiting { plan_id: id, change })
}

/// The name of whatever has this ID. IDs are unique across all tables, so new kinds of items are
/// found without a list that every area has to keep up.
async fn name_of(tx: &WriteTx, id: Option<&str>) -> Result<Option<String>> {
    let Some(id) = id else { return Ok(None) };
    macro_rules! look {
        (main: $($table:ident),*) => {
            $(
                let column = |name: &str| {
                    entities::$table::Column::iter().find(|column| column.as_str() == name)
                };
                // A domain has its host instead of a name.
                if let (Some(key), Some(name)) =
                    (column("id"), column("name").or_else(|| column("host")))
                {
                    let row = entities::$table::Entity::find()
                        .select_only()
                        .column(name)
                        .filter(key.eq(id))
                        .into_tuple::<Option<String>>()
                        .one(&**tx)
                        .await?;
                    if let Some(name) = row {
                        return Ok(name);
                    }
                }
            )*
        };
        (usage: $($table:ident),*) => {};
    }
    podnest_db::each_table!(look);
    Ok(None)
}

fn place(plan_id: &str) -> String {
    format!("plans:{plan_id}")
}

/// Carries out a plan. The person needs `plans.approve` and the permission for the change itself.
pub async fn approve(cx: &Cx, actor: &Actor, plan_id: &str) -> Result<Outcome<Value>> {
    let tx = cx.db.begin_write().await?;
    let result = approve_in(cx, &tx, actor, plan_id).await;
    settle(cx, tx, actor, result).await
}

async fn approve_in(
    cx: &Cx,
    tx: &WriteTx,
    actor: &Actor,
    plan_id: &str,
) -> Result<Outcome<Value>, Stop> {
    let Checked { plan, asker, action, undo_of, target, change } =
        check_plan(cx, tx, actor, plan_id, APPROVE).await?;
    let outdated = |error: Error| outdated(&plan.id, error);
    if let Some(event) = &undo_of {
        open_step(tx, event).await.map_err(outdated)?;
    }

    let (value, undo) = action.make(cx, tx).await.map_err(outdated)?;
    let name = action.entry().name;
    let event = finish(cx, tx, &asker, name, &target, &change, undo, undo_of.as_deref()).await?;
    decide(cx, tx, actor, plan, &target, PlanState::Approved).await?;
    Ok(Outcome::Done { value, audit_event_id: event })
}

/// Shows the new values that a plan hides, to a person who may approve it. It is recorded, without
/// the values.
pub async fn reveal(cx: &Cx, actor: &Actor, plan_id: &str) -> Result<Vec<(&'static str, Secret)>> {
    let tx = cx.db.begin_write().await?;
    let result = reveal_in(cx, &tx, actor, plan_id).await;
    settle(cx, tx, actor, result).await
}

async fn reveal_in(
    cx: &Cx,
    tx: &WriteTx,
    actor: &Actor,
    plan_id: &str,
) -> Result<Vec<(&'static str, Secret)>, Stop> {
    let Checked { plan, action, undo_of, target, .. } =
        check_plan(cx, tx, actor, plan_id, REVEAL).await?;
    if undo_of.is_some() {
        // It is a value that was here before, and those are never shown again.
        let message = "This plan brings back an older value, which is not shown.";
        return Err(Error::conflict(message).into());
    }
    let values = action.hidden_values();
    if values.is_empty() {
        return Err(Error::conflict("This plan has no hidden value.").into());
    }
    let shown: Vec<_> = values.iter().map(|(name, _)| *name).collect();
    let after = json!({ "plan_id": plan.id, "shown": shown });
    let change = Change { after, ..Default::default() };
    record_at(tx, cx.clock.now_ms(), actor, REVEAL, &target, &change).await?;
    Ok(values)
}

/// A plan that can still be carried out, by someone who may approve it.
struct Checked {
    plan: plans::Model,
    asker: Actor,
    action: Box<dyn AnyAction>,
    undo_of: Option<String>,
    target: Target,
    change: Change,
}

fn outdated(plan_id: &str, error: Error) -> Stop {
    match error {
        // Not the plan's fault, so it can be tried again.
        Error::Internal(_) => Stop::Failed(error),
        _ => Stop::Plan { plan_id: plan_id.to_owned(), state: PlanState::Failed, error },
    }
}

/// `event` is what a refusal is recorded as.
async fn check_plan(
    cx: &Cx,
    tx: &WriteTx,
    actor: &Actor,
    plan_id: &str,
    event: &str,
) -> Result<Checked, Stop> {
    let (plan, access) = find(cx, tx, actor, plan_id).await?;
    let asked = cx.secrets.open(plan.args_sealed.as_str(), &place(&plan.id))?;
    let Asked { args, undo_of } = serde_json::from_slice(&asked).internal()?;
    let action = cx.registry.parse(&plan.action, args)?;
    let entry = action.entry();
    let outdated = |error: Error| outdated(&plan.id, error);

    let target = action.find_target(tx).await.map_err(outdated)?;
    require_person(actor, &access, &target, event)?;
    require(&access, entry.permission, event, &target)?;
    for (permission, target) in action.find_needs(tx).await.map_err(outdated)? {
        require(&access, &permission, event, &target)?;
    }

    let asker =
        Actor { kind: ActorKind::parse(&plan.actor_type)?, id: plan.actor_id.clone(), ip: None };
    let (target, change) = match check(cx, tx, &asker, &*action).await {
        Ok(checked) => checked,
        Err(Stop::Refused { .. }) => {
            return Err(outdated(Error::conflict(
                "Whoever asked for this no longer has the permission for it.",
            )));
        }
        Err(Stop::Failed(error)) => return Err(outdated(error)),
        Err(stop) => return Err(stop),
    };
    let same_item = plan.target_type == target.kind
        && plan.target_id == target.id
        && plan.project_id == target.project_id
        && plan.environment_id == target.environment_id;
    if !same_item || serde_json::to_value(&change).internal()? != plan.preview.0 {
        return Err(outdated(Error::conflict(
            "Something changed since this was planned, so it was not done. Ask for it again.",
        )));
    }
    Ok(Checked { plan, asker, action, undo_of, target, change })
}

/// Turns a plan down. It needs `plans.approve`.
pub async fn reject(cx: &Cx, actor: &Actor, plan_id: &str) -> Result<()> {
    let tx = cx.db.begin_write().await?;
    let result = async {
        let (plan, access) = find(cx, &tx, actor, plan_id).await?;
        let target = plan_target(&plan);
        require_person(actor, &access, &target, APPROVE)?;
        decide(cx, &tx, actor, plan, &target, PlanState::Rejected).await?;
        Ok(())
    }
    .await;
    settle(cx, tx, actor, result).await
}

/// A plan that still waits, for someone who belongs to its team.
async fn find(
    cx: &Cx,
    tx: &WriteTx,
    actor: &Actor,
    plan_id: &str,
) -> Result<(plans::Model, Access), Stop> {
    let now = cx.clock.now_ms();
    let access = Access::load(&**tx, actor, now).await?;
    let plan = plans::Entity::find_by_id(plan_id)
        .one(&**tx)
        .await?
        .filter(|plan| access.sees_team(&plan.team_id))
        .ok_or_else(|| Error::not_found("plan"))?;
    if plan.state != PlanState::Waiting {
        return Err(Error::conflict("This plan is already decided or no longer valid.").into());
    }
    if plan.expires_at <= now {
        let error = Error::conflict("This plan is older than a day. Ask for the change again.");
        return Err(Stop::Plan { plan_id: plan.id, state: PlanState::Expired, error });
    }
    Ok((plan, access))
}

/// Only a person decides. Otherwise an AI could approve its own plan with a key.
fn require_person(
    actor: &Actor,
    access: &Access,
    target: &Target,
    event: &str,
) -> Result<(), Stop> {
    let person = matches!(actor.kind, ActorKind::Person | ActorKind::System);
    if person || !access.sees_team(&target.team_id) {
        return require(access, APPROVE, event, target);
    }
    Err(Stop::Refused {
        event: format!("{event}.refused"),
        target: Box::new(target.clone()),
        error: Error::Forbidden { permission: APPROVE.to_owned() },
    })
}

fn plan_target(plan: &plans::Model) -> Target {
    Target {
        team_id: plan.team_id.clone(),
        project_id: plan.project_id.clone(),
        environment_id: plan.environment_id.clone(),
        kind: "plan",
        id: Some(plan.id.clone()),
    }
}

async fn decide(
    cx: &Cx,
    tx: &WriteTx,
    actor: &Actor,
    plan: plans::Model,
    target: &Target,
    state: PlanState,
) -> Result<()> {
    let now = cx.clock.now_ms();
    let event = if state == PlanState::Approved { APPROVE } else { "plans.reject" };
    let change = Change {
        after: json!({ "plan_id": plan.id, "action": plan.action }),
        ..Default::default()
    };
    record_at(tx, now, actor, event, target, &change).await?;
    // Finds nothing if the plan was to delete its own team, because the plan went with it.
    plans::Entity::update_many()
        .col_expr(plans::Column::State, Expr::value(state))
        .col_expr(plans::Column::DecidedBy, Expr::value(actor.id.clone()))
        .col_expr(plans::Column::DecidedAt, Expr::value(now))
        .filter(plans::Column::Id.eq(plan.id))
        .exec(&**tx)
        .await?;
    Ok(())
}
