//! The records of the audit log that are about one app.

use std::collections::{BTreeSet, HashMap};

use podnest_actions::{Target, areas::services::Found};
use podnest_core::Result;
use podnest_db::{
    entities::{
        api_keys, audit_events, backup_plans, crons, deploy_hooks, deploys, domains, env_vars,
        users, volumes,
    },
    kinds::ScopeType,
    sea_orm::{
        ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
        QueryTrait,
        sea_query::{ExprTrait, LikeExpr},
    },
};
use serde_json::Value;

use super::{MOST, TimelineChange, TimelineItem};
use crate::Caller;

const ENV_VAR: &str = "env var";
/// A new deploy is on the line by itself.
const DEPLOYS: [&str; 2] = ["deploys.create", "deploys.upload"];
/// Nothing was changed: it was refused, waits for a person, or somebody only looked.
const NOTHING_CHANGED: [&str; 4] = [".refused", ".waiting", ".reveal", ".read"];
const MOST_FIELDS: usize = 20;

/// Whose records somebody sees. The same rule as for the audit log: all of a team for people whose
/// role covers the whole team, and for everybody what they did themselves.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Seen {
    All,
    Own,
}

impl Seen {
    pub fn of(caller: &Caller, found: &Found) -> Self {
        let log = Target {
            team_id: found.place.project.team_id.clone(),
            project_id: None,
            environment_id: None,
            kind: "audit log",
            id: None,
        };
        if caller.access.allows("audit.read", &log) { Self::All } else { Self::Own }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Own => "own",
        }
    }
}

pub async fn of(
    db: &impl ConnectionTrait,
    caller: &Caller,
    found: &Found,
    seen: Seen,
    from: i64,
) -> Result<Vec<TimelineItem>> {
    use audit_events::Column;

    let mut rows = audit_events::Entity::find()
        .filter(Column::TeamId.eq(&found.place.project.team_id))
        .filter(Column::At.gte(from))
        .filter(Column::Action.is_not_in(DEPLOYS))
        .filter(about(found));
    for end in NOTHING_CHANGED {
        rows = rows.filter(Column::Action.ends_with(end).not());
    }
    if seen == Seen::Own {
        rows = rows.filter(Column::ActorId.eq(&caller.actor.id));
    }
    let rows = rows.order_by_desc(Column::Sequence).limit(MOST + 1).all(db).await?;
    let names = names(db, &rows).await?;
    let reads_env = caller.access.allows("env_vars.read", &found.place.target(ENV_VAR, ""));
    Ok(rows.into_iter().map(|row| show(row, &names, reads_env)).collect())
}

/// Records about the app, about what belongs to it, and about the env vars that it gets.
fn about(found: &Found) -> Condition {
    use audit_events::Column;

    let app = &*found.service.id;
    macro_rules! ids {
        ($table:ident) => {
            $table::Entity::find()
                .select_only()
                .column($table::Column::Id)
                .filter($table::Column::ServiceId.eq(app))
                .into_query()
        };
    }
    let mut about = Condition::any().add(Column::TargetId.eq(app));
    for ids in [
        ids!(backup_plans),
        ids!(crons),
        ids!(deploy_hooks),
        ids!(deploys),
        ids!(domains),
        ids!(volumes),
    ] {
        about = about.add(Column::TargetId.in_subquery(ids));
    }
    // An env var leaves no row behind, but its record says where it was. The value of a name is
    // written with a backslash before each quote, so nobody can put such a text into one.
    let scopes = [
        (ScopeType::Service, app),
        (ScopeType::Environment, &*found.place.environment.id),
        (ScopeType::Project, &*found.place.project.id),
        (ScopeType::Team, &*found.place.project.team_id),
    ];
    let mut env = Condition::any();
    for (scope_type, id) in scopes {
        let live = env_vars::Entity::find()
            .select_only()
            .column(env_vars::Column::Id)
            .filter(env_vars::Column::ScopeType.eq(scope_type))
            .filter(env_vars::Column::ScopeId.eq(id))
            .into_query();
        let text = format!("%\"scope_id\":\"{}\"%", id.replace('_', "\\_"));
        let says = || LikeExpr::new(text.clone()).escape('\\');
        env = env
            .add(Column::TargetId.in_subquery(live))
            .add(Column::Before.like(says()))
            .add(Column::After.like(says()));
    }
    about.add(Condition::all().add(Column::TargetType.eq(ENV_VAR)).add(env))
}

/// Of the people and keys that did something.
async fn names(
    db: &impl ConnectionTrait,
    rows: &[audit_events::Model],
) -> Result<HashMap<String, String>> {
    let actors: BTreeSet<_> = rows.iter().filter_map(|row| row.actor_id.as_deref()).collect();
    let people = users::Entity::find().filter(users::Column::Id.is_in(actors.iter().copied()));
    let keys = api_keys::Entity::find().filter(api_keys::Column::Id.is_in(actors));
    let people = people.all(db).await?.into_iter().map(|user| (user.id, user.name));
    let keys = keys.all(db).await?.into_iter().map(|key| (key.id, key.name));
    Ok(people.chain(keys).collect())
}

fn show(
    row: audit_events::Model,
    names: &HashMap<String, String>,
    reads_env: bool,
) -> TimelineItem {
    let before = row.before.map_or(Value::Null, |json| json.0);
    let after = row.after.map_or(Value::Null, |json| json.0);
    let is_env = row.target_type == ENV_VAR;
    let text = |name: &str| {
        let value = after.get(name).or_else(|| before.get(name));
        value.and_then(Value::as_str).map(str::to_owned)
    };
    let name = match &*row.target_type {
        "service" => None,
        "deploy" => after["number"].as_i64().map(|number| number.to_string()),
        ENV_VAR if !reads_env => None,
        _ => text("name").or_else(|| text("host")),
    };
    // Something new or gone is different in everything, which says nothing.
    let both = before.is_object() && after.is_object();
    let system = row.actor_type == "system";
    TimelineItem {
        id: row.id,
        at: row.at,
        change: Some(TimelineChange {
            actor_name: row
                .actor_id
                .and_then(|id| if system { Some(id) } else { names.get(&id).cloned() }),
            action: row.action,
            actor_type: row.actor_type,
            scope: text("scope_type").filter(|_| is_env),
            target_type: row.target_type,
            name,
            fields: if both { different(&before, &after) } else { Vec::new() },
        }),
        ..Default::default()
    }
}

/// The names of what is different, two levels deep, and never a value.
fn different(before: &Value, after: &Value) -> Vec<String> {
    let names = |value: &Value| -> BTreeSet<String> {
        value.as_object().into_iter().flatten().map(|(name, _)| name.clone()).collect()
    };
    let mut fields = Vec::new();
    for name in names(before).union(&names(after)) {
        let (old, new) = (&before[name], &after[name]);
        if old == new {
            continue;
        }
        if name != "settings" {
            fields.push(name.clone());
            continue;
        }
        let mut inner = names(old);
        inner.append(&mut names(new));
        inner.retain(|one| old.get(one) != new.get(one));
        fields.extend(inner.into_iter().map(|one| format!("{name}.{one}")));
    }
    fields.truncate(MOST_FIELDS);
    fields
}
