use std::fmt::Write;

use podnest_core::{Clock, Result, SystemClock, new_id};
use podnest_db::{
    Db, WriteTx,
    entities::{audit_events, audit_start},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder,
        QuerySelect,
    },
    values::{Json, Sealed},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{Actor, ActorKind};

/// What a change is about, and where it belongs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// Empty only for records without a team, such as a sign-in with an unknown email.
    pub team_id: String,
    pub project_id: Option<String>,
    pub environment_id: Option<String>,
    /// In plain words, such as "project". People see it in messages.
    pub kind: &'static str,
    pub id: Option<String>,
}

/// What a change does, for people to read. It goes into the audit log and into plans, so it must
/// never hold a secret value. Use [`mark`] to show that a secret is a different one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub before: Value,
    pub after: Value,
    pub warnings: Vec<String>,
}

/// A short mark that changes whenever a sealed value is written again, and says nothing about it.
pub fn mark(sealed: &Sealed) -> String {
    hex(&Sha256::digest(sealed.as_str()))[..12].to_owned()
}

/// Writes an audit record. [`run`](crate::run) does this by itself; only sign-in and hooks, which
/// have no action, call it directly.
pub async fn record(
    tx: &WriteTx,
    actor: &Actor,
    event: &str,
    target: &Target,
    change: &Change,
) -> Result<String> {
    record_at(tx, SystemClock.now_ms(), actor, event, target, change).await
}

pub(crate) async fn record_at(
    tx: &WriteTx,
    at_ms: i64,
    actor: &Actor,
    event: &str,
    target: &Target,
    change: &Change,
) -> Result<String> {
    // Only one write transaction runs at a time, so no other record can get in between.
    let last = audit_events::Entity::find()
        .order_by_desc(audit_events::Column::Sequence)
        .one(&**tx)
        .await?;
    let value = |value: &Value| (!value.is_null()).then(|| Json(value.clone()));
    let mut row = audit_events::Model {
        id: new_id("evt"),
        sequence: last.as_ref().map_or(1, |last| last.sequence + 1),
        team_id: Some(target.team_id.clone()).filter(|id| !id.is_empty()),
        actor_type: actor.kind.as_str().to_owned(),
        actor_id: Some(actor.id.clone()).filter(|id| !id.is_empty()),
        action: event.to_owned(),
        target_type: target.kind.to_owned(),
        target_id: target.id.clone(),
        before: value(&change.before),
        after: value(&change.after),
        ip: actor.ip.map(|ip| ip.to_string()),
        at: at_ms,
        previous_fingerprint: last.map_or_else(String::new, |last| last.fingerprint),
        fingerprint: String::new(),
    };
    row.fingerprint = fingerprint(&row);
    let id = row.id.clone();
    audit_events::Entity::insert(audit_events::ActiveModel {
        id: Set(row.id),
        sequence: Set(row.sequence),
        team_id: Set(row.team_id),
        actor_type: Set(row.actor_type),
        actor_id: Set(row.actor_id),
        action: Set(row.action),
        target_type: Set(row.target_type),
        target_id: Set(row.target_id),
        before: Set(row.before),
        after: Set(row.after),
        ip: Set(row.ip),
        at: Set(row.at),
        previous_fingerprint: Set(row.previous_fingerprint),
        fingerprint: Set(row.fingerprint),
    })
    .exec_without_returning(&**tx)
    .await?;
    Ok(id)
}

/// The record about deleting old ones.
pub(crate) const SHORTENED: &str = "history.shorten";

/// The number and fingerprint of the newest record that was deleted because of its age, or 0.
pub(crate) async fn start(db: &impl ConnectionTrait) -> Result<(i64, String)> {
    let start = audit_start::Entity::find().one(db).await?;
    Ok(start.map_or_else(Default::default, |start| (start.sequence, start.fingerprint)))
}

/// Checks the whole audit log. Returns the number of the first record that was changed, or that
/// follows a missing one. Old records may be missing, if one that is still there says so.
pub async fn first_broken_record(db: &Db) -> Result<Option<i64>> {
    loop {
        let from = start(db.read()).await?;
        let broken = broken_after(db, &from).await?;
        // Old ones may have gone while this was reading.
        if start(db.read()).await? == from {
            return Ok(broken);
        }
    }
}

async fn broken_after(db: &Db, (start, fingerprint_there): &(i64, String)) -> Result<Option<i64>> {
    let (mut sequence, mut previous) = (*start, fingerprint_there.clone());
    let mut says_so = *start == 0;
    loop {
        let rows = audit_events::Entity::find()
            .filter(audit_events::Column::Sequence.gt(sequence))
            .order_by_asc(audit_events::Column::Sequence)
            .limit(500)
            .all(db.read())
            .await?;
        if rows.is_empty() {
            return Ok((!says_so).then_some(start + 1));
        }
        for row in rows {
            let in_order = row.sequence == sequence + 1 && row.previous_fingerprint == previous;
            if !in_order || row.fingerprint != fingerprint(&row) {
                return Ok(Some(row.sequence));
            }
            if row.action == SHORTENED
                && row.actor_type == ActorKind::System.as_str()
                && let Some(Json(after)) = &row.after
            {
                says_so |= after["up_to"] == *start && after["fingerprint"] == **fingerprint_there;
            }
            sequence = row.sequence;
            previous = row.fingerprint;
        }
    }
}

/// SHA-256 of the previous fingerprint and every field of the record.
fn fingerprint(row: &audit_events::Model) -> String {
    let fields = json!({
        "id": row.id,
        "sequence": row.sequence,
        "team_id": row.team_id,
        "actor_type": row.actor_type,
        "actor_id": row.actor_id,
        "action": row.action,
        "target_type": row.target_type,
        "target_id": row.target_id,
        "before": row.before.as_ref().map(|json| &json.0),
        "after": row.after.as_ref().map(|json| &json.0),
        "ip": row.ip,
        "at": row.at,
    });
    let mut text = row.previous_fingerprint.clone();
    write_sorted(&fields, &mut text);
    hex(&Sha256::digest(text))
}

/// JSON with sorted keys. `serde_json` sorts them too, but stops doing so as soon as any library in
/// the program switches on its `preserve_order` feature, which would break every old fingerprint.
fn write_sorted(value: &Value, text: &mut String) {
    match value {
        Value::Object(fields) => {
            let mut fields: Vec<_> = fields.iter().collect();
            fields.sort_by_key(|(name, _)| *name);
            text.push('{');
            for (name, value) in fields {
                let _ = write!(text, "{}:", Value::from(name.as_str()));
                write_sorted(value, text);
                text.push(',');
            }
            text.push('}');
        }
        Value::Array(items) => {
            text.push('[');
            for item in items {
                write_sorted(item, text);
                text.push(',');
            }
            text.push(']');
        }
        other => {
            let _ = write!(text, "{other}");
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_text_does_not_depend_on_the_order_of_keys() {
        let mut text = String::new();
        write_sorted(&json!({ "b": [1, { "z": null, "a": "\"🎉\"" }], "a": true }), &mut text);
        assert_eq!(text, r#"{"a":true,"b":[1,{"a":"\"🎉\"","z":null,},],}"#);
    }
}
