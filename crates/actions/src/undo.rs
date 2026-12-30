use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    WriteTx,
    entities::{audit_events, undo_steps},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
    values::Sealed,
};
use serde_json::Value;

use crate::{
    Access, Actor, Cx, Outcome, plan,
    run::{Stop, check, finish, needs_approval, settle},
};

/// How to take a change back.
pub enum Undo {
    Run {
        /// The name of the action that takes it back, such as `projects.rename`.
        action: &'static str,
        args: Value,
        /// What `preview` of that action must show as `before`. If it shows something else, a newer
        /// change is in the way and the undo is refused.
        expects: Value,
    },
    Impossible {
        /// Shown to the person, such as "The files are already deleted."
        reason: String,
    },
}

/// Takes a change back by running the opposite one, with its own permission check and record.
pub async fn undo(cx: &Cx, actor: &Actor, audit_event_id: &str) -> Result<Outcome<Value>> {
    let tx = cx.db.begin_write().await?;
    let result = undo_in(cx, &tx, actor, audit_event_id).await;
    settle(cx, tx, actor, result).await
}

async fn undo_in(
    cx: &Cx,
    tx: &WriteTx,
    actor: &Actor,
    event_id: &str,
) -> Result<Outcome<Value>, Stop> {
    let event = audit_events::Entity::find_by_id(event_id).one(&**tx).await?;
    let access = Access::load(&**tx, actor, cx.clock.now_ms()).await?;
    event
        .filter(|event| access.sees_team(event.team_id.as_deref().unwrap_or_default()))
        .ok_or_else(|| Error::not_found("record"))?;

    let step = open_step(tx, event_id).await?;
    if let Some(reason) = step.impossible_reason {
        return Err(Error::conflict(reason).into());
    }
    let open = |sealed: Option<Sealed>, column: &str| -> Result<Value> {
        let sealed = sealed.ok_or_else(|| Error::conflict("This change cannot be undone."))?;
        let place = format!("undo_steps.{column}:{}", step.id);
        serde_json::from_slice(&cx.secrets.open(sealed.as_str(), &place)?).internal()
    };
    let args = open(step.args_sealed, "args")?;
    let expects = open(step.expects_sealed, "expects")?;

    let action = cx.registry.parse(&step.action.unwrap_or_default(), args)?;
    let (target, change) = check(cx, tx, actor, &*action).await?;
    if change.before != expects {
        return Err(Error::conflict(format!(
            "This {} was changed since, so the older change cannot be undone.",
            target.kind
        ))
        .into());
    }
    if needs_approval(tx, actor, &*action).await? {
        return Ok(plan::save(cx, tx, actor, &*action, Some(event_id), &target, change).await?);
    }
    let (value, undo) = action.make(cx, tx).await?;
    let name = action.entry().name;
    let event = finish(cx, tx, actor, name, &target, &change, undo, Some(event_id)).await?;
    Ok(Outcome::Done { value, audit_event_id: event })
}

/// The undo step of a record, if it was not used yet.
pub(crate) async fn open_step(tx: &WriteTx, event_id: &str) -> Result<undo_steps::Model> {
    let step = undo_steps::Entity::find()
        .filter(undo_steps::Column::AuditEventId.eq(event_id))
        .one(&**tx)
        .await?
        .ok_or_else(|| Error::conflict("This change cannot be undone."))?;
    if step.undone_by_event_id.is_some() {
        return Err(Error::conflict("This change was already undone."));
    }
    Ok(step)
}
