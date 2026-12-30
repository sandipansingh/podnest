//! Which records a caller may see, how they are searched, and how they are shown.

use std::collections::HashMap;

use podnest_actions::{Target, instance_team};
use podnest_core::{Error, Result};
use podnest_db::{
    Db,
    entities::{api_keys, audit_events, undo_steps, users},
    sea_orm::{
        ColumnTrait, Condition, EntityTrait, QueryFilter, QuerySelect, QueryTrait, Select,
        sea_query::{Expr, ExprTrait, Func, LikeExpr},
    },
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};

use crate::Caller;

const LONGEST_SEARCH: usize = 200;

#[derive(Debug, Serialize, ToSchema)]
pub struct AuditEvent {
    pub id: String,
    pub sequence: i64,
    pub team_id: Option<String>,
    /// `person`, `api_key`, `mcp` or `system`.
    pub actor_type: String,
    pub actor_id: Option<String>,
    /// The name of the person or the key today. Empty once they are gone.
    pub actor_name: Option<String>,
    /// The name of the action. It ends in `.refused` if the permission was missing.
    pub action: String,
    pub target_type: String,
    pub target_id: Option<String>,
    pub before: Option<Value>,
    pub after: Option<Value>,
    pub ip: Option<String>,
    pub at: i64,
    /// Empty if nothing was changed, such as for a sign-in.
    pub undo: Option<UndoState>,
    /// The record that this change took back, if it was an undo.
    pub undo_of: Option<String>,
}

/// Whether a change can be taken back.
#[derive(Debug, Serialize, ToSchema)]
pub struct UndoState {
    /// `possible`, `undone` or `impossible`. It is still refused if something newer is in the way,
    /// or if the person may not make the opposite change.
    pub state: &'static str,
    /// Why it is impossible.
    pub reason: Option<String>,
    /// The record of the change that took it back.
    pub by: Option<String>,
}

impl From<undo_steps::Model> for UndoState {
    fn from(step: undo_steps::Model) -> Self {
        let state = if step.undone_by_event_id.is_some() {
            "undone"
        } else if step.impossible_reason.is_some() {
            "impossible"
        } else {
            "possible"
        };
        Self { state, reason: step.impossible_reason, by: step.undone_by_event_id }
    }
}

/// Which records to show. All that are given must fit.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct Search {
    /// Text to find in the action, the target, the values, the address, or the name or email of
    /// whoever did it.
    pub q: Option<String>,
    /// The name of one action, such as `projects.rename`.
    pub action: Option<String>,
    /// `person`, `api_key`, `mcp` or `system`.
    pub actor_type: Option<String>,
    pub actor_id: Option<String>,
    /// Such as `project`.
    pub target_type: Option<String>,
    pub target_id: Option<String>,
    pub team_id: Option<String>,
    /// The earliest time, in milliseconds since 1970.
    pub from: Option<i64>,
    /// The latest time, in milliseconds since 1970.
    pub to: Option<i64>,
}

fn log_of(team_id: String) -> Target {
    Target { team_id, project_id: None, environment_id: None, kind: "audit log", id: None }
}

/// The log of the whole install, which belongs to the first team.
pub async fn install_log(db: &Db) -> Result<Target> {
    Ok(log_of(instance_team(db.read()).await?))
}

/// The records a caller may see.
async fn visible(db: &Db, caller: &Caller) -> Result<Condition> {
    use audit_events::Column;

    let access = &caller.access;
    let own_teams = access.team_ids();
    // A record does not say which project it was about. So only people whose role covers the whole
    // team see its log.
    let mut whole = own_teams.clone();
    whole.retain(|team_id| access.allows("audit.read", &log_of(team_id.clone())));
    // Everyone sees what they did themselves, such as their own sign-ins. But not in a team that
    // they left.
    let own = Condition::all()
        .add(Column::ActorId.eq(caller.actor.id.as_str()))
        .add(Column::TeamId.is_null().or(Column::TeamId.is_in(own_teams)));
    let mut visible = Condition::any().add(Column::TeamId.is_in(whole)).add(own);
    // Records without a team, such as failed sign-ins, are about people of every team. So only
    // whoever runs the install sees them.
    let install = install_log(db).await?;
    if access.allows("audit.read", &install) && access.allows("settings.update", &install) {
        visible = visible.add(Column::TeamId.is_null());
    }
    Ok(visible)
}

impl Search {
    /// The records that fit, out of those the caller may see.
    pub async fn rows(&self, db: &Db, caller: &Caller) -> Result<Select<audit_events::Entity>> {
        use audit_events::Column;

        let mut rows = audit_events::Entity::find().filter(visible(db, caller).await?);
        for (column, wanted) in [
            (Column::Action, &self.action),
            (Column::ActorType, &self.actor_type),
            (Column::ActorId, &self.actor_id),
            (Column::TargetType, &self.target_type),
            (Column::TargetId, &self.target_id),
            (Column::TeamId, &self.team_id),
        ] {
            if let Some(wanted) = wanted {
                rows = rows.filter(column.eq(wanted.as_str()));
            }
        }
        if let Some(from) = self.from {
            rows = rows.filter(Column::At.gte(from));
        }
        if let Some(to) = self.to {
            rows = rows.filter(Column::At.lte(to));
        }
        let text = self.q.as_deref().map(str::trim).unwrap_or_default();
        if text.chars().count() > LONGEST_SEARCH {
            let message = format!("Search for at most {LONGEST_SEARCH} characters.");
            return Err(Error::invalid("q", message));
        }
        Ok(if text.is_empty() { rows } else { rows.filter(anywhere(text)) })
    }
}

fn anywhere(text: &str) -> Condition {
    use audit_events::Column;

    let people = users::Entity::find()
        .select_only()
        .column(users::Column::Id)
        .filter(has(users::Column::Name, text).add(has(users::Column::Email, text)))
        .into_query();
    let keys = api_keys::Entity::find()
        .select_only()
        .column(api_keys::Column::Id)
        .filter(has(api_keys::Column::Name, text))
        .into_query();
    // The values are kept as JSON, where a quote has a backslash in front of it.
    let quoted = Value::from(text).to_string();
    let in_json = &quoted[1..quoted.len() - 1];
    [Column::Action, Column::TargetType, Column::TargetId, Column::ActorId, Column::Ip]
        .into_iter()
        .fold(Condition::any(), |any, column| any.add(has(column, text)))
        .add(has(Column::Before, in_json))
        .add(has(Column::After, in_json))
        .add(Column::ActorId.in_subquery(people))
        .add(Column::ActorId.in_subquery(keys))
}

/// Whether a column contains a text, in capitals or not. SQLite only knows the capitals of English,
/// so the text is also looked for as it was typed.
fn has(column: impl ColumnTrait, text: &str) -> Condition {
    let pattern = |text: &str| {
        let mut pattern = String::from("%");
        for letter in text.chars() {
            if matches!(letter, '%' | '_' | '\\') {
                pattern.push('\\');
            }
            pattern.push(letter);
        }
        pattern.push('%');
        LikeExpr::new(pattern).escape('\\')
    };
    let column = Expr::col(column.as_column_ref());
    Condition::any()
        .add(Expr::expr(Func::lower(column.clone())).like(pattern(&text.to_lowercase())))
        .add(column.like(pattern(text)))
}

/// Adds the names of who did it, and whether it can be undone.
pub async fn describe(db: &Db, rows: Vec<audit_events::Model>) -> Result<Vec<AuditEvent>> {
    let ids = || rows.iter().map(|row| row.id.as_str());
    let actors = || rows.iter().filter_map(|row| row.actor_id.as_deref());

    let mut names: HashMap<String, String> = HashMap::new();
    let people = users::Entity::find().filter(users::Column::Id.is_in(actors()));
    names.extend(people.all(db.read()).await?.into_iter().map(|user| (user.id, user.name)));
    let keys = api_keys::Entity::find().filter(api_keys::Column::Id.is_in(actors()));
    names.extend(keys.all(db.read()).await?.into_iter().map(|key| (key.id, key.name)));

    let steps = undo_steps::Entity::find().filter(undo_steps::Column::AuditEventId.is_in(ids()));
    let steps = steps.all(db.read()).await?;
    let mut steps: HashMap<_, _> =
        steps.into_iter().map(|step| (step.audit_event_id.clone(), step)).collect();
    let undone =
        undo_steps::Entity::find().filter(undo_steps::Column::UndoneByEventId.is_in(ids()));
    let undone = undone.all(db.read()).await?;
    let mut undone: HashMap<_, _> = undone
        .into_iter()
        .filter_map(|step| Some((step.undone_by_event_id?, step.audit_event_id)))
        .collect();

    let show = |row: audit_events::Model| {
        // A part of Podnest is its own name.
        let system = row.actor_type == "system";
        let name = |id: &String| if system { Some(id.clone()) } else { names.get(id).cloned() };
        AuditEvent {
            actor_name: row.actor_id.as_ref().and_then(name),
            undo: steps.remove(&row.id).map(Into::into),
            undo_of: undone.remove(&row.id),
            id: row.id,
            sequence: row.sequence,
            team_id: row.team_id,
            actor_type: row.actor_type,
            actor_id: row.actor_id,
            action: row.action,
            target_type: row.target_type,
            target_id: row.target_id,
            before: row.before.map(|json| json.0),
            after: row.after.map(|json| json.0),
            ip: row.ip,
            at: row.at,
        }
    };
    Ok(rows.into_iter().map(show).collect())
}
