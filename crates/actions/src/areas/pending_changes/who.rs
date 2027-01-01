//! Who changed what waits, from the audit log.

use podnest_core::created_at_ms;
use podnest_db::{entities::audit_events, sea_orm::QuerySelect};

use super::{kept::Asked, *};

/// How far back it looks. What is older stays without a name.
const RECORDS: u64 = 500;

/// Who made a change. Only whoever may read the audit log may see it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct By {
    /// `person`, `api_key`, `mcp` or `system`.
    pub actor_type: String,
    pub actor_id: Option<String>,
    pub at: i64,
}

pub(super) async fn add(
    db: &impl ConnectionTrait,
    found: &Found,
    now: &Now,
    asked: Option<&Asked>,
    storage: Option<&Storage>,
    changes: &mut [Pending],
) -> Result<()> {
    if changes.is_empty() {
        return Ok(());
    }
    // One that was deleted and made again has another ID.
    let targets = |change: &Pending| -> Vec<String> {
        let name = &change.name;
        let ids = match change.kind {
            PendingKind::EnvVar => {
                let id = |asked: &Asked| asked.env.get(name).map(|var| var.id.clone());
                [id(&now.asked), asked.and_then(id)]
            }
            PendingKind::Volume => {
                [now.storage.id_of(name), storage.and_then(|old| old.id_of(name))]
                    .map(Option::<&String>::cloned)
            }
            _ => [Some(found.service.id.clone()), None],
        };
        ids.into_iter().flatten().collect()
    };
    // What waits was saved after the live version began.
    let live = found.service.live_deploy_id.as_deref();
    let since = live.and_then(created_at_ms).unwrap_or_default();
    let all: BTreeSet<String> = changes.iter().flat_map(&targets).collect();
    let events = audit_events::Entity::find()
        .filter(audit_events::Column::TeamId.eq(&*found.place.project.team_id))
        .filter(audit_events::Column::At.gte(since))
        .filter(audit_events::Column::TargetId.is_in(all))
        .order_by_desc(audit_events::Column::Sequence)
        .limit(RECORDS)
        .all(db)
        .await?;
    for change in changes.iter_mut() {
        let targets = targets(change);
        let event = events.iter().find(|event| {
            let is_target = |id: &String| targets.contains(id);
            event.target_id.as_ref().is_some_and(is_target) && touches(event, change)
        });
        change.by = event.map(|event| By {
            actor_type: event.actor_type.clone(),
            actor_id: event.actor_id.clone(),
            at: event.at,
        });
    }
    Ok(())
}

/// Whether a record is about this part of what it changed.
fn touches(event: &audit_events::Model, change: &Pending) -> bool {
    let side = |json: &Option<podnest_db::values::Json>| {
        json.as_ref().map(|json| json.0.clone()).unwrap_or_default()
    };
    let (mut before, mut after) = (side(&event.before), side(&event.after));
    let name = change.name.split('.').next().unwrap_or_default();
    let differs = |part: &str, name: &str| before[part][name] != after[part][name];
    match change.kind {
        PendingKind::Setting => differs("settings", name) || before[name] != after[name],
        PendingKind::Source => differs("source", name),
        // The record of a new file names its images, and that of the others their paths.
        PendingKind::File => {
            let part = if name == "compose_file" { "images" } else { "files" };
            event.action == "compose.change" && !after[part].is_null()
        }
        PendingKind::EnvVar | PendingKind::Volume => {
            // Neither reaches the app.
            let ignored = if change.kind == PendingKind::EnvVar { "secret" } else { "name" };
            for side in [&mut before, &mut after] {
                if let Some(side) = side.as_object_mut() {
                    side.remove(ignored);
                }
            }
            before != after
        }
    }
}
