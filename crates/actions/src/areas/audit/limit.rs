//! How long the history is kept. For good, until an Owner of the first team chooses a time. Then
//! the oldest records go, for all teams, because they form one chain.
//!
//! [`ShortenHistory`] writes a record of its own about that, so the check for missing records still
//! proves that nobody else removed any.

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{audit_events, audit_start, settings, undo_steps},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder,
        QuerySelect, sea_query::OnConflict,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::is_newest;
use crate::{
    Action, Actor, Change, Cx, Risk, Target, Undo, audit::start, instance_team, register_action,
    run,
};

const KEY: &str = "audit_keep";
/// Much longer than the bin and everything else that still needs its records.
pub const CHOICES: [i64; 4] = [90, 180, 365, 730];
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// Nothing goes until so long after the choice. Whoever got into an account cannot hide at once what
/// they did there, and a mistake can be taken back.
pub const TIME_TO_UNDO_MS: i64 = 7 * DAY_MS;
/// So many go at once, so that nobody waits long for the database.
const AT_ONCE: u64 = 500;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Keep {
    /// Empty keeps them for good.
    pub days: Option<i64>,
    /// When that was chosen.
    pub since: i64,
}

impl Keep {
    /// When the first records go.
    pub fn begins_at(&self) -> Option<i64> {
        self.days.map(|_| self.since + TIME_TO_UNDO_MS)
    }
}

pub async fn keep(db: &impl ConnectionTrait) -> Result<Keep> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(KEY)).one(db).await?;
    let Some(value) = row.and_then(|row| row.value) else { return Ok(Keep::default()) };
    serde_json::from_value(value.0).internal()
}

pub async fn keep_target(db: &impl ConnectionTrait) -> Result<Target> {
    Ok(Target {
        team_id: instance_team(db).await?,
        project_id: None,
        environment_id: None,
        kind: "setting",
        id: Some(KEY.to_owned()),
    })
}

fn shown(days: Option<i64>) -> Value {
    json!({ "days": days })
}

/// Chooses how long the history of the whole install is kept.
#[derive(Serialize, Deserialize)]
pub struct SetHistoryLimit {
    /// Empty keeps it for good.
    pub days: Option<i64>,
}

register_action!(SetHistoryLimit);

#[async_trait]
impl Action for SetHistoryLimit {
    const NAME: &'static str = "history_limit.set";
    const PERMISSION: &'static str = "settings.update";
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        keep_target(&**tx).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        if self.days.is_some_and(|days| !CHOICES.contains(&days)) {
            let message = "Choose 90, 180, 365 or 730 days, or leave it empty to keep it for good.";
            return Err(Error::invalid("days", message));
        }
        let before = keep(&**tx).await?.days;
        let mut warnings = Vec::new();
        if let Some(days) = self.days
            && before.is_none_or(|before| days < before)
        {
            warnings.push(format!(
                "In 7 days, records older than {days} days are deleted for good, those of every \
                 team. Until then you can take this back."
            ));
        }
        Ok(Change { before: shown(before), after: shown(self.days), warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let before = keep(&**tx).await?;
        if before.days != self.days {
            let keep = Keep { days: self.days, since: cx.clock.now_ms() };
            settings::Entity::insert(settings::ActiveModel {
                id: Set(new_id("set")),
                key: Set(KEY.to_owned()),
                value: Set(Some(Json(json!(keep)))),
                ..Default::default()
            })
            .on_conflict(
                OnConflict::column(settings::Column::Key)
                    .update_column(settings::Column::Value)
                    .to_owned(),
            )
            .exec_without_returning(&**tx)
            .await?;
        }
        let args = json!({ "days": before.days });
        Ok(((), Undo::Run { action: Self::NAME, args, expects: shown(self.days) }))
    }
}

/// Lets the history begin after this record. Only [`shorten`] does this, and only `engine` calls it.
#[derive(Serialize, Deserialize)]
pub struct ShortenHistory {
    up_to: i64,
    days: i64,
}

register_action!(ShortenHistory);

impl ShortenHistory {
    async fn last(&self, tx: &WriteTx) -> Result<audit_events::Model> {
        let last = audit_events::Entity::find()
            .filter(audit_events::Column::Sequence.eq(self.up_to))
            .one(&**tx)
            .await?;
        let changed = || Error::conflict("The history or its limit was changed meanwhile.");
        if keep(&**tx).await?.days != Some(self.days) || self.up_to <= start(&**tx).await?.0 {
            return Err(changed());
        }
        last.ok_or_else(changed)
    }
}

#[async_trait]
impl Action for ShortenHistory {
    const NAME: &'static str = crate::audit::SHORTENED;
    // The same that the limit itself needs. No route does this.
    const PERMISSION: &'static str = "settings.update";
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        keep_target(&**tx).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let last = self.last(tx).await?;
        let after = json!({
            "deleted": last.sequence - start(&**tx).await?.0,
            "older_than_days": self.days,
            // The check compares these two with the beginning of the chain.
            "up_to": last.sequence,
            "fingerprint": last.fingerprint,
        });
        let warnings = vec!["This cannot be undone.".to_owned()];
        Ok(Change { before: Value::Null, after, warnings })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let last = self.last(tx).await?;
        audit_start::Entity::delete_many().exec(&**tx).await?;
        audit_start::Entity::insert(audit_start::ActiveModel {
            id: Set("start".to_owned()),
            sequence: Set(last.sequence),
            fingerprint: Set(last.fingerprint),
        })
        .exec_without_returning(&**tx)
        .await?;
        let reason = "These records were older than the limit that an Owner chose.".to_owned();
        Ok(((), Undo::Impossible { reason }))
    }
}

/// Lets the history begin later, if records are older than the limit. Call it every hour, and then
/// [`delete_old`]. Without a limit it asks the database one small question.
pub async fn shorten(cx: &Cx) -> Result<()> {
    // With a wrong clock, or in an older copy of the database, records would look old that are not.
    if let Some(action) = due(cx).await?
        && is_newest(cx).await?
    {
        run(cx, &Actor::system("history"), action).await?;
    }
    Ok(())
}

async fn due(cx: &Cx) -> Result<Option<ShortenHistory>> {
    let db = cx.db.read();
    let keep = keep(db).await?;
    let (Some(days), Some(begins_at)) = (keep.days, keep.begins_at()) else { return Ok(None) };
    let now = cx.clock.now_ms();
    if now < begins_at {
        return Ok(None);
    }
    let old = now - days * DAY_MS;
    let (from, _) = start(db).await?;
    let all = || audit_events::Entity::find().filter(audit_events::Column::Sequence.gt(from));
    // Only what stands before the first newer one, because the rest must stay one chain.
    let first_kept = all()
        .filter(audit_events::Column::At.gte(old))
        .order_by_asc(audit_events::Column::Sequence)
        .one(db)
        .await?;
    let mut going = all();
    if let Some(first) = first_kept {
        going = going.filter(audit_events::Column::Sequence.lt(first.sequence));
    }
    // Once a day is enough. And the record about this must not be a reason for the next one, or it
    // would never end.
    let reason = going
        .clone()
        .filter(audit_events::Column::At.lt(old - DAY_MS))
        .filter(audit_events::Column::Action.ne(ShortenHistory::NAME));
    if reason.one(db).await?.is_none() {
        return Ok(None);
    }
    let last = going.order_by_desc(audit_events::Column::Sequence).one(db).await?;
    Ok(last.map(|last| ShortenHistory { up_to: last.sequence, days }))
}

/// Deletes some of the records before the start. Returns whether there may be more. If Podnest stops
/// in between, the next look goes on.
pub async fn delete_old(cx: &Cx) -> Result<bool> {
    let (up_to, _) = start(cx.db.read()).await?;
    let ids: Vec<String> = audit_events::Entity::find()
        .select_only()
        .column(audit_events::Column::Id)
        .filter(audit_events::Column::Sequence.lte(up_to))
        .order_by_asc(audit_events::Column::Sequence)
        .limit(AT_ONCE)
        .into_tuple()
        .all(cx.db.read())
        .await?;
    if ids.is_empty() {
        return Ok(false);
    }
    let tx = cx.db.begin_write().await?;
    let steps = undo_steps::Column::AuditEventId.is_in(&ids);
    undo_steps::Entity::delete_many().filter(steps).exec(&*tx).await?;
    let events = audit_events::Column::Id.is_in(&ids);
    audit_events::Entity::delete_many().filter(events).exec(&*tx).await?;
    tx.commit().await?;
    Ok(true)
}
